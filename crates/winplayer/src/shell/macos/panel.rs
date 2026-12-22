//! File dialogs: `NSOpenPanel` and `NSSavePanel`, not modal. They are
//! started and answer later, so the loop goes on (a modal one would stop
//! winit's from inside one of its callbacks).
//!
//! The panel belongs to another process of the system, and making one may
//! run a loop of AppKit's until that answers. Inside a callback of winit's
//! that ends the program: an event it has put off for later is then handled
//! too early, and it panics. So the panel is made from the main queue.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSModalPanelWindowLevel, NSModalResponse, NSModalResponseOK, NSOpenPanel,
    NSSavePanel,
};
use objc2_foundation::{NSArray, NSOperationQueue, NSString, NSURL};

use super::{menu, DialogKind, DialogRequest, DialogResult, Emit, Event};

pub(super) struct Panels {
    emit: Emit,
    open: Arc<AtomicBool>,
}

/// The extensions of the first filter (`*.mp3` → `mp3`); none = all files.
fn extensions(r: &DialogRequest) -> Vec<Retained<NSString>> {
    r.filters.first().map_or_else(Vec::new, |f| {
        f.globs
            .iter()
            .filter_map(|g| g.strip_prefix("*."))
            .map(NSString::from_str)
            .collect()
    })
}

impl Panels {
    pub(super) fn new(emit: Emit) -> Panels {
        Panels {
            emit,
            open: Arc::default(),
        }
    }

    /// False if a dialog is open already.
    pub(super) fn show(&self, _mtm: MainThreadMarker, token: u32, r: DialogRequest) -> bool {
        if self.open.swap(true, Ordering::Relaxed) {
            return false;
        }
        let me = Panels {
            emit: self.emit.clone(),
            open: Arc::clone(&self.open),
        };
        let make = RcBlock::new(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                me.make(mtm, token, r.clone());
            }
        });
        // SAFETY: the main queue runs the block, on this thread; what it holds
        // may be dropped on any.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&make) };
        true
    }

    fn make(&self, mtm: MainThreadMarker, token: u32, r: DialogRequest) {
        let opens = (r.kind != DialogKind::SaveFile).then(|| {
            let p = NSOpenPanel::openPanel(mtm);
            p.setCanChooseFiles(r.kind != DialogKind::Folder);
            p.setCanChooseDirectories(r.kind == DialogKind::Folder);
            p.setAllowsMultipleSelection(r.kind == DialogKind::OpenFiles);
            p
        });
        let panel: Retained<NSSavePanel> = match &opens {
            Some(p) => Retained::into_super(p.clone()),
            None => NSSavePanel::savePanel(mtm),
        };
        let title = NSString::from_str(&r.title);
        panel.setTitle(Some(&title));
        // An open panel shows no title.
        panel.setMessage(Some(&title));
        if opens.is_none() {
            panel.setNameFieldStringValue(&NSString::from_str(&r.file_name));
        }
        panel.setCanCreateDirectories(true);
        if let Some(d) = r.start() {
            let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(d), true);
            panel.setDirectoryURL(Some(&url));
        }
        let types = extensions(&r);
        if !types.is_empty() {
            // (Its successor takes `UTType`s, from one more framework.)
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&types)));
        }
        // Above our own windows that stay on top.
        panel.setLevel(NSModalPanelWindowLevel);
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);

        let zh = !r.title.is_ascii();
        let edit = menu::add_edit_menu(mtm, zh);
        let (emit, open, asked) = (self.emit.clone(), Arc::clone(&self.open), panel.clone());
        let done = RcBlock::new(move |response: NSModalResponse| {
            if let Some(i) = &edit {
                menu::remove(i);
            }
            open.store(false, Ordering::Relaxed);
            let mut paths = Vec::new();
            if response == NSModalResponseOK {
                let urls: Vec<Retained<NSURL>> = match &opens {
                    Some(p) => p.URLs().to_vec(),
                    None => asked.URL().into_iter().collect(),
                };
                paths.extend(urls.iter().filter_map(|u| u.path()).map(|p| p.to_string()));
            }
            let result = if paths.is_empty() {
                DialogResult::Cancelled
            } else {
                r.finish(paths)
            };
            emit(Event::Dialog { token, result });
        });
        panel.beginWithCompletionHandler(&done);
    }
}
