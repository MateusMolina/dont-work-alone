//! Performs the notification decided by the core.

use dwa_core::service::Notification;
use std::io::Write;

pub fn perform(n: &Notification) {
    match n {
        Notification::Visual => {}
        Notification::Bell => {
            // In tmux this becomes a quiet window flag (monitor-bell), not a sound.
            let mut out = std::io::stdout();
            let _ = out.write_all(b"\x07");
            let _ = out.flush();
        }
        Notification::Os { title, body } => os(title.clone(), body.clone()),
    }
}

#[cfg(feature = "os-notify")]
fn os(title: String, body: String) {
    // Never block the UI on the notification daemon.
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new().appname("Don't Work Alone").summary(&title).body(&body).show();
    });
}

#[cfg(not(feature = "os-notify"))]
fn os(_title: String, _body: String) {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x07");
    let _ = out.flush();
}
