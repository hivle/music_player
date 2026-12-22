//! The macOS app without a window yet, as `mod linux` in `main.rs` without
//! `cfg(wp_screens)`: menu bar, menu-bar item, media keys, files and
//! playback work.
//!
//! Nothing in `mod linux` is about Linux: `winplayer::app::unix` and
//! `wp_ui::window` have the same API on macOS, and what is special to a Mac
//! app starts in `Sink::init_shell`. Once the screens are compiled off
//! Windows, delete this file and give that module
//! `cfg(any(target_os = "linux", target_os = "macos"))`.
//! (Its window icon is Linux's own: a Mac app has the bundle's.) Then delete
//! `packaging/macos/NOT-READY`.

use std::cell::RefCell;
use std::rc::Rc;

use winplayer::app::unix::Sink;
use winplayer::app::{App, AppConfig};
use winplayer::shell::instance_unix;
use wp_ui::window;

pub fn run() -> i32 {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .filter_map(|a| a.into_string().ok())
        .collect();
    let args = instance_unix::file_args(&args);
    if instance_unix::forward_to_existing_instance(&args) {
        return 0;
    }
    window::init();
    let sink = Sink::new();
    let _ = sink.watch_signals();
    let cfg = match AppConfig::unix() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("WinPlayer could not open its data folder: {e}");
            return 1;
        }
    };
    let app = Rc::new(RefCell::new(App::new(cfg, sink.host())));
    sink.attach(&app);
    eprintln!("WinPlayer: this build has no window yet");
    sink.init_shell(window::WinId::from_raw(0), true);
    sink.with_app(|a| a.start(&args));

    let code = window::run();

    sink.with_app(App::quit);
    sink.shutdown_shell();
    drop(app);
    drop(sink);
    wp_ui::gfx::shutdown();
    code
}
