//! Whether the person is away from this machine, whatever app they work in: by the last key or
//! mouse event the system saw, not by what happens in the terminal (r-away).

use super::tmux;
use dwa_core::service::Presence;
use dwa_core::time::Ts;
use std::process::Command;

/// Without input for this long the person is away, from then on.
const LONG: i64 = 5 * 60;
/// The system is asked this often.
const EVERY: i64 = 3;
/// Where the system does not tell: too short to be away.
const UNKNOWN: i64 = LONG - 1;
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
    /// The system does not tell when the last input was.
    pub untold: bool,
}

/// What is known from one look to the next.
#[derive(Default)]
pub struct Watch {
    looked: Option<Ts>,
    away: Option<Ts>,
    /// When an app last kept the display on.
    held: Ts,
    /// The last input on this machine, as far as it is known.
    used: Ts,
}

impl Watch {
    /// Whether the person is here at `now`, and when they last did something on this machine,
    /// when something was last typed in tmux at `typed`.
    pub fn look(&mut self, now: Ts, typed: Ts) -> (Presence, Ts) {
        // The first input after a time away counts at once.
        if self.away.is_none() && self.looked.is_some_and(|t| (0..EVERY).contains(&(now - t))) {
            self.used = self.used.max(typed);
            return (Presence::Here, self.used);
        }
        let s = signs();
        // Over ssh the input of the person is only what they type here.
        let there = self.judge(now, Signs { idle: s.idle.min(now - typed), ..s });
        self.used = self.used.max(typed);
        (there, self.used)
    }

    pub fn judge(&mut self, now: Ts, s: Signs) -> Presence {
        let there = self.weigh(now, s);
        self.away = if let Presence::Away(since) = there { Some(since) } else { None };
        if !s.untold {
            self.used = self.used.max(now - s.idle);
        }
        there
    }

    fn weigh(&mut self, now: Ts, s: Signs) -> Presence {
        let before = self.looked.replace(now);
        let slept = before.filter(|t| now - t > SLEPT);
        if s.locked {
            return Presence::Away(slept.unwrap_or(now));
        }
        if s.held {
            self.held = now;
        }
        if s.idle < LONG || s.held {
            return slept.map_or(Presence::Here, Presence::Slept);
        }
        // What went before counts.
        Presence::Away(slept.unwrap_or(self.held.max(now - s.idle + LONG)).min(now))
    }
}

fn signs() -> Signs {
    // To try it: seconds without input, and `locked` or `held`.
    if let Some(said) = tmux::dir().ok().and_then(|d| std::fs::read_to_string(d.join("idle")).ok()) {
        let idle = said.split_whitespace().find_map(|w| w.parse().ok()).unwrap_or(0);
        return Signs { idle, locked: said.contains("locked"), held: said.contains("held"), untold: false };
    }
    system().unwrap_or(Signs { idle: UNKNOWN, untold: true, ..Signs::default() })
}

#[cfg(target_os = "macos")]
fn system() -> Option<Signs> {
    let root = output("ioreg", &["-n", "Root", "-d1"])?;
    let input = output("ioreg", &["-r", "-d1", "-c", "IOHIDSystem"])?;
    let idle = idle(&input)?;
    let held = || output("pmset", &["-g", "assertions"]).is_some_and(|o| holds(&o));
    Some(Signs { idle, locked: root.contains("\"IOConsoleLocked\" = Yes"), held: idle >= LONG && held(), untold: false })
}

/// Not known elsewhere yet: there the person is never away, but while the machine sleeps.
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
        assert_eq!(w.judge(10_000, s(2)), Presence::Here);
        assert_eq!(w.judge(10_050, s(299)), Presence::Here);
        assert_eq!(w.judge(10_055, s(301)), Presence::Away(10_054), "the five minutes count");
        assert_eq!(w.judge(10_060, s(0)), Presence::Here);
    }

    #[test]
    fn where_the_system_does_not_tell_only_tmux_says_it_was_used() {
        let mut w = Watch::default();
        w.judge(10_000, Signs { idle: UNKNOWN, untold: true, ..Signs::default() });
        assert_eq!(w.used, 0);
    }

    #[test]
    fn a_video_counts_until_it_ends_and_a_locked_screen_never() {
        let mut w = Watch::default();
        let held = |idle| Signs { idle, held: true, ..Signs::default() };
        assert_eq!(w.judge(10_000, held(400)), Presence::Here);
        assert_eq!(w.judge(10_003, Signs { idle: 403, ..Signs::default() }), Presence::Away(10_000));
        assert_eq!(w.judge(10_006, Signs { locked: true, ..held(406) }), Presence::Away(10_006));
    }

    #[test]
    fn asleep_since_the_last_look() {
        let mut w = Watch::default();
        w.judge(10_000, Signs::default());
        assert_eq!(w.judge(13_600, Signs { idle: 1, ..Signs::default() }), Presence::Slept(10_000));
        assert_eq!(w.judge(17_200, Signs { locked: true, ..Signs::default() }), Presence::Away(13_600));
    }

    #[test]
    fn what_the_system_says() {
        assert_eq!(idle("  |   \"HIDIdleTime\" = 301500000000\n"), Some(301));
        assert!(holds("   PreventUserIdleDisplaySleep    1\n") && !holds("   PreventUserIdleDisplaySleep    0\n   PreventUserIdleSystemSleep    1"));
        #[cfg(target_os = "macos")]
        assert!(system().is_some());
    }
}
