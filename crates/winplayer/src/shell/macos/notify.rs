//! Notifications through `UNUserNotificationCenter`.
//!
//! The framework knows apps by their bundle: asked for the center of a
//! program without one it raises an exception, which would end the process.
//! So a program that was not started from an app bundle has none
//! ([`Notes::new`] is `None`). An app the user has not given permission, or
//! whose signature the system does not accept for this, gets an error for
//! its request, and the notification is dropped: nothing depends on it.

use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_foundation::{ns_string, NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use block2::{DynBlock, RcBlock};

use super::{Emit, Event};
use crate::app::Command;

struct Ivars {
    emit: Emit,
}

define_class!(
    // SAFETY:
    // - The superclass NSObject does not have any subclassing requirements.
    // - `Clicks` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "WPNotificationClicks"]
    #[ivars = Ivars]
    /// Hears of clicks on notifications (on any thread: `Emit` allows it).
    struct Clicks;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for Clicks {}

    // SAFETY: the signatures are those of the protocol, and each method
    // calls its completion handler once.
    unsafe impl UNUserNotificationCenterDelegate for Clicks {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // Also while the app is active: the app notifies only when none
            // of its windows is on the screen.
            done.call((
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,
            ));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            _response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            (self.ivars().emit)(Event::Command(Command::ShowWindow));
            done.call(());
        }
    }
);

pub(super) struct Notes {
    center: Retained<UNUserNotificationCenter>,
    /// Kept because the center does not.
    _clicks: Retained<Clicks>,
}

/// The program runs from an app bundle.
fn bundled() -> bool {
    let b = NSBundle::mainBundle();
    b.bundleIdentifier().is_some() && b.bundlePath().to_string().ends_with(".app")
}

impl Notes {
    pub(super) fn new(emit: &Emit) -> Option<Notes> {
        if !bundled() {
            return None;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let clicks = Clicks::alloc().set_ivars(Ivars { emit: emit.clone() });
        // SAFETY: the designated initialiser of NSObject.
        let clicks: Retained<Clicks> = unsafe { msg_send![super(clicks), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*clicks)));
        Some(Notes {
            center,
            _clicks: clicks,
        })
    }

    /// The user is asked for permission at the first one; later the system
    /// answers by itself.
    pub(super) fn notify(&self, title: &str, text: &str) {
        let (title, text) = (title.to_owned(), text.to_owned());
        let answered = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
            if granted.as_bool() {
                post(&title, &text);
            }
        });
        self.center
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert,
                &answered,
            );
    }
}

/// On any thread: the center may be used from all.
fn post(title: &str, text: &str) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(text));
    // One identifier: a new notification takes the place of the last.
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        ns_string!("winplayer"),
        &content,
        None,
    );
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, None);
}

impl Drop for Notes {
    fn drop(&mut self) {
        self.center.setDelegate(None);
        self.center.removeAllDeliveredNotifications();
    }
}
