//! Common file dialogs, message boxes and Show in Explorer.
//!
//! The dialogs are modal: call them with no borrow of the App held, then
//! hand the result to the App (`crate::app::win::Sink` has helpers that do
//! exactly this). Each takes the folder to start in
//! ([`App::dialog_dir`](crate::app::App::dialog_dir)); the caller
//! remembers the result's folder with
//! [`App::remember_dialog_path`](crate::app::App::remember_dialog_path).
//! Titles and filters are bilingual (`zh` = Chinese UI). `None` = cancelled.

use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog,
    ILCreateFromPathW, ILFree, IShellItem, SHCreateItemFromParsingName, SHOpenFolderAndSelectItems,
    ShellExecuteW, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_NOREADONLYRETURN, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
    MB_YESNO, SW_SHOWNORMAL,
};

use wp_core::formats::AUDIO_EXTENSIONS;
use wp_core::paths;

fn tr(zh: bool, en: &str, cn: &str) -> HSTRING {
    HSTRING::from(if zh { cn } else { en })
}

fn item_path(item: &IShellItem) -> Option<String> {
    // SAFETY: the returned string is copied, then freed.
    unsafe {
        let p: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

fn make<D: Interface>(
    clsid: &windows::core::GUID,
    add: FILEOPENDIALOGOPTIONS,
    title: &HSTRING,
    start: Option<&str>,
) -> Option<D> {
    // SAFETY: COM calls on a dialog we create (COM is initialised on the
    // UI thread by the app).
    unsafe {
        let d: IFileDialog = CoCreateInstance(clsid, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = d.GetOptions().unwrap_or_default();
        d.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | add)
            .ok()?;
        let _ = d.SetTitle(title);
        if let Some(dir) = start.filter(|d| paths::is_dir(d)) {
            if let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir), None)
            {
                let _ = d.SetFolder(&item);
            }
        }
        d.cast().ok()
    }
}

/// "Open music files": multi-select, audio files and playlists / CUE
/// sheets. Returns the chosen paths.
pub fn open_audio_files(owner: HWND, start: Option<&str>, zh: bool) -> Option<Vec<String>> {
    let d: IFileOpenDialog = make(
        &FileOpenDialog,
        FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST,
        &tr(zh, "Open music files", "打开音乐文件"),
        start,
    )?;
    let mut spec: String = AUDIO_EXTENSIONS
        .iter()
        .map(|e| format!("*{e}"))
        .collect::<Vec<_>>()
        .join(";");
    spec.push_str(";*.m3u;*.m3u8;*.cue");
    let (n1, s1) = (
        tr(zh, "Music and playlists", "音乐和歌单"),
        HSTRING::from(spec),
    );
    let (n2, s2) = (tr(zh, "All files", "所有文件"), HSTRING::from("*.*"));
    let types = [
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(n1.as_ptr()),
            pszSpec: PCWSTR(s1.as_ptr()),
        },
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(n2.as_ptr()),
            pszSpec: PCWSTR(s2.as_ptr()),
        },
    ];
    // SAFETY: COM calls; the filter strings outlive the dialog.
    unsafe {
        d.SetFileTypes(&types).ok()?;
        let _ = d.SetFileTypeIndex(1);
        d.Show(Some(owner)).ok()?;
        item_paths(&d)
    }
}

/// What was chosen in a multi-select dialog.
///
/// # Safety
/// `d` has been shown and answered.
unsafe fn item_paths(d: &IFileOpenDialog) -> Option<Vec<String>> {
    // SAFETY: COM calls on a live dialog.
    unsafe {
        let items = d.GetResults().ok()?;
        let n = items.GetCount().ok()?;
        let out: Vec<String> = (0..n)
            .filter_map(|i| items.GetItemAt(i).ok())
            .filter_map(|it| item_path(&it))
            .collect();
        (!out.is_empty()).then_some(out)
    }
}

/// Pick a music folder.
pub fn pick_folder(owner: HWND, start: Option<&str>, zh: bool) -> Option<String> {
    let d: IFileOpenDialog = make(
        &FileOpenDialog,
        FOS_PICKFOLDERS,
        &tr(zh, "Add a music folder", "添加音乐文件夹"),
        start,
    )?;
    // SAFETY: COM calls on the dialog.
    unsafe {
        d.Show(Some(owner)).ok()?;
        item_path(&d.GetResult().ok()?)
    }
}

/// "Import playlists": multi-select, `.m3u` / `.m3u8`.
pub fn open_playlist_files(owner: HWND, start: Option<&str>, zh: bool) -> Option<Vec<String>> {
    let d: IFileOpenDialog = make(
        &FileOpenDialog,
        FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST,
        &tr(zh, "Import playlists", "导入歌单"),
        start,
    )?;
    let (n1, s1) = (
        tr(zh, "Playlists (*.m3u, *.m3u8)", "歌单 (*.m3u, *.m3u8)"),
        HSTRING::from("*.m3u;*.m3u8"),
    );
    let (n2, s2) = (tr(zh, "All files", "所有文件"), HSTRING::from("*.*"));
    let types = [
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(n1.as_ptr()),
            pszSpec: PCWSTR(s1.as_ptr()),
        },
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(n2.as_ptr()),
            pszSpec: PCWSTR(s2.as_ptr()),
        },
    ];
    // SAFETY: COM calls; the strings outlive the dialog.
    unsafe {
        d.SetFileTypes(&types).ok()?;
        let _ = d.SetFileTypeIndex(1);
        d.Show(Some(owner)).ok()?;
        item_paths(&d)
    }
}

/// A file-name-safe default name: `\ / : * ? " < > |` and control
/// characters become `_`, trailing dots and spaces go.
pub fn safe_file_name(name: &str, fallback: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if (c as u32) < 32 || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
    }
    if s.is_empty() {
        fallback.to_owned()
    } else {
        s
    }
}

/// "Export playlist": a `.m3u8` to save, named after the playlist.
pub fn save_playlist_file(
    owner: HWND,
    start: Option<&str>,
    name: &str,
    zh: bool,
) -> Option<String> {
    let d: IFileSaveDialog = make(
        &FileSaveDialog,
        FOS_OVERWRITEPROMPT | FOS_NOREADONLYRETURN,
        &tr(zh, "Export playlist", "导出歌单"),
        start,
    )?;
    let (n1, s1) = (
        tr(zh, "M3U8 playlist (*.m3u8)", "M3U8 歌单 (*.m3u8)"),
        HSTRING::from("*.m3u8"),
    );
    let types = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(n1.as_ptr()),
        pszSpec: PCWSTR(s1.as_ptr()),
    }];
    let file = HSTRING::from(safe_file_name(name, if zh { "歌单" } else { "Playlist" }));
    // SAFETY: COM calls; the strings outlive the dialog.
    unsafe {
        d.SetFileTypes(&types).ok()?;
        let _ = d.SetDefaultExtension(&HSTRING::from("m3u8"));
        let _ = d.SetFileName(&file);
        d.Show(Some(owner)).ok()?;
        item_path(&d.GetResult().ok()?)
    }
}

/// A Yes / No question (No is the default). True for Yes.
pub fn confirm(owner: HWND, text: &str) -> bool {
    // SAFETY: plain modal call.
    unsafe {
        MessageBoxW(
            Some(owner),
            &HSTRING::from(text),
            &HSTRING::from("WinPlayer"),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
    }
}

/// An information box.
pub fn inform(owner: HWND, title: &str, text: &str) {
    // SAFETY: plain modal call.
    unsafe {
        MessageBoxW(
            Some(owner),
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// A warning box.
pub fn warn(owner: HWND, text: &str) {
    // SAFETY: plain modal call.
    unsafe {
        MessageBoxW(
            Some(owner),
            &HSTRING::from(text),
            &HSTRING::from("WinPlayer"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

/// Opens Explorer with the file selected (its folder if the file is gone).
pub fn show_in_explorer(path: &str) {
    if path.is_empty() {
        return;
    }
    if !paths::exists(path) {
        let dir = paths::parent(path);
        if paths::is_dir(dir) {
            open_folder(dir);
        }
        return;
    }
    let w = HSTRING::from(path.replace('/', "\\"));
    // SAFETY: the PIDL is freed after use.
    let ok = unsafe {
        let pidl = ILCreateFromPathW(&w);
        if pidl.is_null() {
            false
        } else {
            let r = SHOpenFolderAndSelectItems(pidl, None, 0).is_ok();
            ILFree(Some(pidl));
            r
        }
    };
    if !ok {
        let args = HSTRING::from(format!("/select,\"{}\"", path.replace('/', "\\")));
        // SAFETY: plain call.
        unsafe {
            ShellExecuteW(
                None,
                &HSTRING::from("open"),
                &HSTRING::from("explorer.exe"),
                &args,
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

/// Opens a web page in the default browser. Only an `https://` URL is
/// handed to the shell (anything else could name a program or a file).
pub fn open_url(url: &str) {
    if !crate::update::is_https(url) {
        return;
    }
    // SAFETY: plain call; the strings outlive it.
    unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &HSTRING::from(url),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Opens a folder in Explorer.
pub fn open_folder(dir: &str) {
    // SAFETY: plain call.
    unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &HSTRING::from(dir),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}
