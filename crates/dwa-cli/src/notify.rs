//! Alerts (@session/alert): a bell, and an OS pop-up where the build has one.

use std::io::Write;

pub fn alert(title: &str, body: &str) {
    // In tmux the bell becomes a window flag (monitor-bell).
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x07");
    let _ = out.flush();
    os(title.to_string(), body.to_string());
}

#[cfg(feature = "os-notify")]
fn os(title: String, body: String) {
    // Never block the interface on the notification daemon.
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new().appname("Don't Work Alone").summary(&title).body(&body).show();
    });
}

#[cfg(not(feature = "os-notify"))]
fn os(_title: String, _body: String) {}
