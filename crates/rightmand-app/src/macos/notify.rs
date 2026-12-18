//! User-visible failure reports.
//!
//! Every notice is written to the log. When RightMand runs from its app
//! bundle it is also posted as a notification; an unbundled binary has no
//! notification identity, and `UNUserNotificationCenter` would throw.

use std::sync::atomic::{AtomicU64, Ordering};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::runtime::Bool;
use objc2_foundation::{NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNUserNotificationCenter,
};

use super::login_item;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Something that went wrong while running a shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// Short headline, e.g. the shortcut's name.
    pub title: String,
    /// What happened.
    pub body: String,
}

/// Logs `notice` and, when possible, shows it as a notification.
///
/// Callable from any thread; never blocks.
pub fn post(notice: Notice) {
    log::warn!("{}: {}", notice.title, notice.body);
    DispatchQueue::main().exec_async(move || deliver(notice));
}

fn deliver(notice: Notice) {
    if !login_item::is_bundled() {
        return;
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let on_authorized = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        if granted.as_bool() {
            add_request(&notice);
        }
    });
    // Asking again after the user has decided is a no-op that just reports
    // the stored decision, so there is no need to cache it.
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert,
        &on_authorized,
    );
}

fn add_request(notice: &Notice) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&notice.title));
    content.setBody(&NSString::from_str(&notice.body));
    let identifier = format!(
        "rightmand.notice.{}",
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    );
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&identifier),
        &content,
        None,
    );
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, None);
}
