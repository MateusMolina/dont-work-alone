//! Whether the person is away from this machine, whatever app they work in: by the last key or
//! mouse event the system saw, not by what happens in the terminal.

use super::tmux;
use dwa_core::time::Ts;
use std::process::Command;

/// Without input for this long the person is away, since the last one.
const LONG: i64 = 5 * 60;
/// The system is asked this often.
const EVERY: i64 = 3;
/// When this much time passed unnoticed, the machine slept.
const SLEPT: i64 = 60;

/// What the system tells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signs {
    /// Seconds since the last input.
    pub idle: i64,
    pub locked: bool,
    /// Whether an app keeps the display on, as for a video. Asked only after `LONG`.
    pub held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    Here,
    /// Away since then.
    Away(Ts),
    /// Here again, after the machine slept since then.
    Slept(Ts),
}

/// What is known from one look to the next.
#[derive(Default)]
pub struct Watch {
    looked: Option<Ts>,
    /// The latest moment the person was known to be here.
    here: Ts,
}

impl Watch {
    /// What there is to tell at `now`, or nothing when it is not time to look, or no way to.
    pub fn look(&mut self, now: Ts, away: bool) -> Option<Told> {
        // The first input after a time away counts at once.
        if !away && self.looked.is_some_and(|t| (0..EVERY).contains(&(now - t))) {
            return None;
        }
        Some(self.judge(now, signs(now)?))
    }

    fn judge(&mut self, now: Ts, s: Signs) -> Told {
        let before = self.looked.replace(now);
        let slept = before.filter(|t| now - t > SLEPT);
        if s.locked {
            return Told::Away(slept.unwrap_or(now));
        }
        if s.idle < LONG || s.held {
            self.here = if s.held { now } else { self.here.max(now - s.idle) };
            return slept.map_or(Told::Here, Told::Slept);
        }
        Told::Away(self.here.max(now - s.idle))
    }
}

fn signs(now: Ts) -> Option<Signs> {
    // To try it: seconds without input, and `locked` or `held`.
    if let Ok(said) = std::fs::read_to_string(tmux::dir().ok()?.join("idle")) {
        let idle = said.split_whitespace().find_map(|w| w.parse().ok()).unwrap_or(0);
        return Some(Signs { idle, locked: said.contains("locked"), held: said.contains("held") });
    }
    // Over ssh the input of this machine is not that of the person: what they type here is.
    if std::env::var_os("SSH_CONNECTION").is_some_and(|v| !v.is_empty()) {
        return Some(Signs { idle: now - tmux::typed()?, ..Signs::default() });
    }
    system()
}

#[cfg(target_os = "macos")]
fn system() -> Option<Signs> {
    let root = output("ioreg", &["-n", "Root", "-d1"])?;
    let input = output("ioreg", &["-r", "-d1", "-c", "IOHIDSystem"])?;
    let idle = idle(&input)?;
    let held = || output("pmset", &["-g", "assertions"]).is_some_and(|o| holds(&o));
    Some(Signs { idle, locked: root.contains("\"IOConsoleLocked\" = Yes"), held: idle >= LONG && held() })
}

/// Not known elsewhere yet: there the person is never away.
#[cfg(not(target_os = "macos"))]
fn system() -> Option<Signs> {
    None
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn idle(ioreg: &str) -> Option<i64> {
    let line = ioreg.lines().find(|l| l.contains("\"HIDIdleTime\" ="))?;
    let nanos: i64 = line.rsplit('=').next()?.trim().parse().ok()?;
    Some(nanos / 1_000_000_000)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn holds(pmset: &str) -> bool {
    pmset.lines().any(|l| {
        let mut words = l.split_whitespace();
        words.next() == Some("PreventUserIdleDisplaySleep") && words.next().is_some_and(|n| n != "0")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn away_after_five_minutes_since_the_last_input() {
        let mut w = Watch::default();
        let s = |idle| Signs { idle, ..Signs::default() };
        assert_eq!(w.judge(10_000, s(2)), Told::Here);
        assert_eq!(w.judge(10_050, s(299)), Told::Here);
        assert_eq!(w.judge(10_055, s(301)), Told::Away(9_998), "the last input known, not one before it");
        assert_eq!(w.judge(10_060, s(0)), Told::Here);
    }

    #[test]
    fn a_video_counts_until_it_ends_and_a_locked_screen_never() {
        let mut w = Watch::default();
        let held = |idle| Signs { idle, held: true, ..Signs::default() };
        assert_eq!(w.judge(10_000, held(400)), Told::Here);
        assert_eq!(w.judge(10_003, Signs { idle: 403, ..Signs::default() }), Told::Away(10_000));
        assert_eq!(w.judge(10_006, Signs { locked: true, ..held(406) }), Told::Away(10_006));
    }

    #[test]
    fn asleep_since_the_last_look() {
        let mut w = Watch::default();
        w.judge(10_000, Signs::default());
        assert_eq!(w.judge(13_600, Signs { idle: 1, ..Signs::default() }), Told::Slept(10_000));
        assert_eq!(w.judge(17_200, Signs { locked: true, ..Signs::default() }), Told::Away(13_600));
    }

    #[test]
    fn what_the_system_says() {
        assert_eq!(idle("  |   \"HIDIdleTime\" = 301500000000\n"), Some(301));
        assert!(holds("   PreventUserIdleDisplaySleep    1\n") && !holds("   PreventUserIdleDisplaySleep    0\n   PreventUserIdleSystemSleep    1"));
        #[cfg(target_os = "macos")]
        assert!(system().is_some());
    }
}
