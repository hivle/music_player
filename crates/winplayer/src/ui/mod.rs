//! The screens of the approved design (`docs/design/`), built on `wp-ui`.
//!
//! * [`model`]: the narrow view model the screens read ([`model::ViewModel`])
//!   and the [`model::Command`]s they send back.
//! * [`fake`]: a [`model::ViewModel`] with the mockup's invented content
//!   (screens demo, screenshots, tests).
//! * [`text`]: English / Chinese strings and number formats.
//! * [`metrics`]: the main window's sizes and the arithmetic of its stretch
//!   layout (the design is 340 wide; a wider window stretches).
//! * [`Screens`]: creates and owns the main window, mini mode
//!   and every popup, and keeps them in step with the model.
//!
//! The screens never block and never reach into the player: every user
//! action becomes a [`model::Command`], delivered to
//! [`model::ViewModel::command`] from the UI thread's message loop (not from
//! inside a window procedure), after which the screens re-read the model.

pub mod fake;
pub mod metrics;
pub mod model;
pub mod text;

mod bars;
mod clock;
mod draw;
mod input;
mod list;
mod lyrics;
mod main_window;
mod mini;
mod popup;
mod screens;
mod songs;
mod uninstall;

pub use screens::{Demo, Left, Message, MessageKind, Screens, StartOptions, TrayAct};

/// Runs the body of a test that measures text on the one thread all such
/// tests share, which never ends, as the app does it from one thread only:
/// Wine does not always survive another thread's first use of DirectWrite
/// while a thread that used it ends. (As `on_gfx_thread` in wp-ui's tests.)
#[cfg(test)]
fn on_text_thread(body: fn()) {
    use std::sync::{mpsc, Mutex, OnceLock};
    type Job = (fn(), mpsc::Sender<std::thread::Result<()>>);
    static JOBS: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for (body, done) in rx {
                let _ = done.send(std::panic::catch_unwind(body));
            }
        });
        Mutex::new(tx)
    });
    let (done, result) = mpsc::channel();
    jobs.lock()
        .unwrap_or_else(|e| e.into_inner())
        .send((body, done))
        .expect("the text thread is running");
    if let Err(panic) = result.recv().expect("the text thread answers") {
        std::panic::resume_unwind(panic);
    }
}
