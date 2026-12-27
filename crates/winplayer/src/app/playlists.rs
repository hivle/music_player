//! User playlists, stored exactly as the C++ app stored them:
//!
//! * `<data>/playlists/<id>.m3u8`: UTF-8 M3U8 with relative paths;
//! * settings `playlists.order` = the ids in display order, joined by `|`;
//! * settings `playlists.name.<id>` = the display name;
//! * settings `playlists.view.<id>` = how it is shown ([`PlaylistView`]), if
//!   not as a list of songs in its own order (new with the Rust app).
//!
//! Ids are file stems; new lists get the next free number. Files in the
//! folder that are missing from the order (settings lost) are appended.

use wp_core::paths;
use wp_core::playlist::Playlist;
use wp_core::playlist_io::{self, PlaylistEntry, PlaylistError};
use wp_core::settings::Settings;
use wp_core::track::TrackInfo;

use super::types::PlaylistId;

/// Settings key of the list order.
pub const KEY_ORDER: &str = "playlists.order";
/// Settings key prefix of list names.
pub const KEY_NAME_PREFIX: &str = "playlists.name.";
/// Settings key prefix of the lists' views.
pub const KEY_VIEW_PREFIX: &str = "playlists.view.";
/// 2.1.9 had only "without headings" here. Not read any more.
const KEY_PLAIN_PREFIX: &str = "playlists.plain.";

/// The order a playlist is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaylistSort {
    /// The user's own.
    #[default]
    Own,
    /// By title.
    Title,
    /// By artist, then album.
    Artist,
    /// By album; the songs of one by disc and track number.
    Album,
    /// What was added last comes first: the own order backwards.
    Newest,
}

impl PlaylistSort {
    /// Every one, in the order of the menu.
    pub const ALL: [PlaylistSort; 5] = [
        PlaylistSort::Own,
        PlaylistSort::Title,
        PlaylistSort::Artist,
        PlaylistSort::Album,
        PlaylistSort::Newest,
    ];

    fn name(self) -> &'static str {
        match self {
            PlaylistSort::Own => "order",
            PlaylistSort::Title => "title",
            PlaylistSort::Artist => "artist",
            PlaylistSort::Album => "album",
            PlaylistSort::Newest => "newest",
        }
    }
}

/// How a playlist is shown. The order of its file is never changed by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlaylistView {
    /// The order.
    pub sort: PlaylistSort,
    /// With a heading wherever the album changes.
    pub albums: bool,
}

impl PlaylistView {
    /// Whether there are album headings. (By title every song would get
    /// one.)
    pub fn headings(self) -> bool {
        self.albums && self.sort != PlaylistSort::Title
    }

    /// `artist`, `artist+albums`; `None` for the default.
    fn setting(self) -> Option<String> {
        let plus = if self.albums { "+albums" } else { "" };
        (self != PlaylistView::default()).then(|| format!("{}{plus}", self.sort.name()))
    }

    fn from_setting(v: &str) -> Option<PlaylistView> {
        // (As 2.1.10 wrote them.)
        let v = match v {
            "albums" => "album+albums",
            "order" => "order+albums",
            v => v,
        };
        let (name, albums) = match v.strip_suffix("+albums") {
            Some(name) => (name, true),
            None => (v, false),
        };
        let sort = PlaylistSort::ALL.into_iter().find(|s| s.name() == name)?;
        Some(PlaylistView { sort, albums })
    }
}

#[cfg(test)]
thread_local! {
    /// For the tests of the album headings: the view of new lists.
    pub(crate) static FIRST_VIEW: std::cell::Cell<PlaylistView> =
        const { std::cell::Cell::new(PlaylistView { sort: PlaylistSort::Own, albums: false }) };
}

/// How a list is shown until the user says otherwise.
fn first_view() -> PlaylistView {
    #[cfg(test)]
    return FIRST_VIEW.get();
    #[cfg(not(test))]
    PlaylistView::default()
}

/// Splits a `|`-joined setting, dropping empty parts (as the C++ `split`).
pub(crate) fn split_bar(s: &str) -> Vec<String> {
    s.split('|')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The music folders as one setting: joined with `|`, as the C++ app does.
/// Off Windows a folder's own name may hold that character: it is doubled.
pub(crate) fn join_folders(folders: &[String]) -> String {
    let own: Vec<String> = folders
        .iter()
        .map(|f| {
            if cfg!(windows) {
                f.clone()
            } else {
                f.replace('|', "||")
            }
        })
        .collect();
    own.join("|")
}

/// The folders [`join_folders`] joined; empty ones are dropped.
pub(crate) fn split_folders(s: &str) -> Vec<String> {
    if cfg!(windows) {
        return split_bar(s);
    }
    let mut out = Vec::new();
    let mut folder = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        // (No path starts with one: at the start each is a separator.)
        let own = !folder.is_empty() && chars.next_if(|&n| c == '|' && n == '|').is_some();
        if c != '|' || own {
            folder.push(c);
        } else {
            out.push(std::mem::take(&mut folder));
        }
    }
    out.push(folder);
    out.retain(|f| !f.is_empty());
    out
}

/// One user playlist.
#[derive(Debug)]
pub struct UserList {
    /// Session handle.
    pub id: PlaylistId,
    /// File stem (`playlists/<key>.m3u8`, `playlists.name.<key>`).
    pub key: String,
    /// The rows ([`Playlist::name`] is the display name, [`Playlist::file`]
    /// the `.m3u8`).
    pub list: Playlist,
    /// How it is shown.
    pub view: PlaylistView,
}

/// Every user playlist, in display order.
#[derive(Debug, Default)]
pub struct Playlists {
    dir: String,
    lists: Vec<UserList>,
    next_handle: u32,
    next_file_id: u64,
}

impl Playlists {
    /// Loads the lists from `dir` (`<data>/playlists`) and the settings.
    /// `resolve` turns an entry into the library's copy of the track when it
    /// has one.
    pub fn load(
        dir: &str,
        settings: &Settings,
        mut resolve: impl FnMut(&PlaylistEntry) -> TrackInfo,
    ) -> Playlists {
        let mut p = Playlists {
            dir: dir.to_owned(),
            lists: Vec::new(),
            next_handle: 1,
            next_file_id: 1,
        };
        let mut keys = split_bar(settings.get_or(KEY_ORDER, ""));
        if paths::is_dir(dir) {
            let files = paths::list_files(dir, false, |f| paths::extension_lower(f) == ".m3u8");
            for f in files {
                let k = paths::stem(&f).to_owned();
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
        for key in keys {
            if p.lists.iter().any(|l| l.key == key) {
                continue;
            }
            let name = settings
                .get(&format!("{KEY_NAME_PREFIX}{key}"))
                .unwrap_or(&key)
                .to_owned();
            let mut list = Playlist::new(name);
            list.file = paths::join(dir, &format!("{key}.m3u8"));
            if paths::is_file(&list.file) {
                if let Ok(entries) = playlist_io::load_playlist_file(&list.file) {
                    let tracks: Vec<TrackInfo> = entries.iter().map(&mut resolve).collect();
                    list.add_tracks(&tracks, None);
                }
            }
            list.clear_modified();
            if let Ok(n) = key.parse::<u64>() {
                p.next_file_id = p.next_file_id.max(n.saturating_add(1));
            }
            let view = settings
                .get(&format!("{KEY_VIEW_PREFIX}{key}"))
                .and_then(PlaylistView::from_setting)
                .unwrap_or_else(first_view);
            p.push(key, list, view);
        }
        p
    }

    fn push(&mut self, key: String, list: Playlist, view: PlaylistView) -> PlaylistId {
        let id = PlaylistId(self.next_handle);
        self.next_handle += 1;
        self.lists.push(UserList {
            id,
            key,
            list,
            view,
        });
        id
    }

    /// The folder of the `.m3u8` files.
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// Every list, in display order.
    pub fn all(&self) -> &[UserList] {
        &self.lists
    }

    /// Number of lists.
    pub fn len(&self) -> usize {
        self.lists.len()
    }

    /// No lists.
    pub fn is_empty(&self) -> bool {
        self.lists.is_empty()
    }

    /// Position of `id` in the display order.
    pub fn index_of(&self, id: PlaylistId) -> Option<usize> {
        self.lists.iter().position(|l| l.id == id)
    }

    /// The list `id`.
    pub fn get(&self, id: PlaylistId) -> Option<&UserList> {
        self.lists.iter().find(|l| l.id == id)
    }

    /// The list `id`, mutable.
    pub fn get_mut(&mut self, id: PlaylistId) -> Option<&mut UserList> {
        self.lists.iter_mut().find(|l| l.id == id)
    }

    /// The list at display position `index`.
    pub fn at(&self, index: usize) -> Option<&UserList> {
        self.lists.get(index)
    }

    fn save_order(&self, settings: &mut Settings) {
        let ids: Vec<&str> = self.lists.iter().map(|l| l.key.as_str()).collect();
        settings.set(KEY_ORDER, &ids.join("|"));
    }

    /// Creates an empty list called `name` (already trimmed, non-empty),
    /// writes its empty file and its settings keys. Returns its handle.
    pub fn create(&mut self, name: &str, settings: &mut Settings) -> PlaylistId {
        let mut n = self.next_file_id;
        while self.lists.iter().any(|l| l.key == n.to_string())
            || paths::exists(&paths::join(&self.dir, &format!("{n}.m3u8")))
        {
            n += 1;
        }
        self.next_file_id = n + 1;
        let key = n.to_string();
        let mut list = Playlist::new(name);
        list.file = paths::join(&self.dir, &format!("{key}.m3u8"));
        let _ = paths::create_dirs(&self.dir);
        let _ = playlist_io::save_m3u8(&list.file, &[], true);
        list.clear_modified();
        settings.set(&format!("{KEY_NAME_PREFIX}{key}"), name);
        // (Of a list whose file was deleted by hand.)
        settings.remove(&format!("{KEY_VIEW_PREFIX}{key}"));
        let id = self.push(key, list, first_view());
        self.save_order(settings);
        id
    }

    /// Deletes a list: its file, its name key, its place in the order.
    pub fn delete(&mut self, id: PlaylistId, settings: &mut Settings) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let l = self.lists.remove(i);
        let _ = std::fs::remove_file(&l.list.file);
        settings.remove(&format!("{KEY_NAME_PREFIX}{}", l.key));
        settings.remove(&format!("{KEY_VIEW_PREFIX}{}", l.key));
        settings.remove(&format!("{KEY_PLAIN_PREFIX}{}", l.key));
        self.save_order(settings);
        true
    }

    /// Renames a list (`name` trimmed, non-empty). False if unchanged.
    pub fn rename(&mut self, id: PlaylistId, name: &str, settings: &mut Settings) -> bool {
        let Some(l) = self.get_mut(id) else {
            return false;
        };
        if l.list.name == name {
            return false;
        }
        l.list.name = name.to_owned();
        let key = format!("{KEY_NAME_PREFIX}{}", l.key);
        settings.set(&key, name);
        true
    }

    /// Sets how a list is shown. False if unchanged.
    pub fn set_view(
        &mut self,
        id: PlaylistId,
        view: PlaylistView,
        settings: &mut Settings,
    ) -> bool {
        let Some(l) = self.get_mut(id).filter(|l| l.view != view) else {
            return false;
        };
        l.view = view;
        let key = format!("{KEY_VIEW_PREFIX}{}", l.key);
        match view.setting() {
            Some(v) => settings.set(&key, &v),
            None => {
                settings.remove(&key);
            }
        }
        settings.remove(&format!("{KEY_PLAIN_PREFIX}{}", l.key));
        true
    }

    /// Moves a list to display position `to`. False if nothing changed.
    pub fn reorder(&mut self, id: PlaylistId, to: usize, settings: &mut Settings) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let to = to.min(self.lists.len() - 1);
        if i == to {
            return false;
        }
        let l = self.lists.remove(i);
        self.lists.insert(to, l);
        self.save_order(settings);
        true
    }

    /// Lists that need saving.
    pub fn any_modified(&self) -> bool {
        self.lists.iter().any(|l| l.list.is_modified())
    }

    /// Saves every modified list (relative paths). Returns the first error.
    pub fn save_dirty(&mut self) -> Result<(), PlaylistError> {
        let mut first = Ok(());
        if self.any_modified() {
            let _ = paths::create_dirs(&self.dir);
        }
        for l in &mut self.lists {
            if !l.list.is_modified() {
                continue;
            }
            match playlist_io::save_m3u8(&l.list.file, l.list.items(), true) {
                Ok(()) => l.list.clear_modified(),
                Err(e) => {
                    if first.is_ok() {
                        first = Err(e);
                    }
                }
            }
        }
        first
    }

    /// Every list, mutable (tag results).
    pub(crate) fn lists_mut(&mut self) -> impl Iterator<Item = &mut UserList> {
        self.lists.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_are_kept_as_text() {
        for sort in PlaylistSort::ALL {
            for albums in [false, true] {
                let v = PlaylistView { sort, albums };
                let text = v.setting();
                assert_eq!(text.is_none(), v == PlaylistView::default());
                if let Some(t) = text {
                    assert_eq!(PlaylistView::from_setting(&t), Some(v), "{t}");
                }
            }
        }
        let old = |v| PlaylistView::from_setting(v).unwrap();
        assert_eq!(
            (old("albums").sort, old("albums").albums),
            (PlaylistSort::Album, true)
        );
        assert_eq!(
            (old("order").sort, old("order").albums),
            (PlaylistSort::Own, true)
        );
        assert_eq!(PlaylistView::from_setting("sideways"), None);
        assert_eq!(PlaylistView::from_setting(""), None);
    }
}
