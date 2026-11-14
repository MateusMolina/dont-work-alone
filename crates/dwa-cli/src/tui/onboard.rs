//! First run: create the first domain(s) and, optionally, grow an idle world.

use super::app::{App, Mode};
use super::input::Input;
use crate::idle;
use dwa_core::model::{fmt_fs, parse_fs};
use dwa_core::strategy::StrategyKind;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Name,
    Strategy,
    Target,
    More,
    World,
}

pub struct Onboard {
    pub step: Step,
    pub input: Input,
    pub name: String,
    /// Domains created so far.
    pub created: Vec<String>,
    pub error: Option<String>,
}

impl Onboard {
    pub fn new() -> Onboard {
        Onboard { step: Step::Name, input: Input::default(), name: String::new(), created: vec![], error: None }
    }
}

/// `My Work` → `my-work`: domain names are single words.
fn normalize(name: &str) -> String {
    name.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("-")
}

impl App {
    pub(super) fn onboard_key(&mut self, mut ob: Onboard, k: KeyEvent) {
        ob.error = None;
        if k.code == KeyCode::Esc {
            self.finish_onboarding(&ob);
            return;
        }
        match ob.step {
            Step::Name => match k.code {
                KeyCode::Enter => {
                    let name = normalize(&ob.input.text);
                    if name.is_empty() {
                        ob.error = Some("type a name, e.g. work".into());
                    } else if self.svc.domain(&name).is_ok() {
                        ob.error = Some(format!("{name} already exists"));
                    } else {
                        ob.name = name;
                        ob.input.take();
                        ob.step = Step::Strategy;
                    }
                }
                _ => {
                    ob.input.handle(k);
                }
            },
            Step::Strategy => match k.code {
                KeyCode::Char('1') => {
                    ob.input = Input { text: "4".into(), cursor: 1 };
                    ob.step = Step::Target;
                }
                KeyCode::Char('2') => self.create(&mut ob, StrategyKind::comeback()),
                KeyCode::Char('3') => self.create(&mut ob, StrategyKind::Free),
                KeyCode::Backspace => ob.step = Step::Name,
                _ => {}
            },
            Step::Target => match k.code {
                KeyCode::Enter => match parse_fs(if ob.input.text.trim().is_empty() { "4" } else { &ob.input.text }) {
                    Ok(fu) if fu > 0 => self.create(&mut ob, StrategyKind::DailyTarget { target_fu: fu }),
                    _ => ob.error = Some("a number like 4 or 2.5".into()),
                },
                _ => {
                    ob.input.handle(k);
                }
            },
            Step::More => match k.code {
                KeyCode::Char('y') => {
                    ob.input.take();
                    ob.step = Step::Name;
                }
                KeyCode::Char('n') | KeyCode::Enter => {
                    if self.game.is_some() && self.world.is_none() {
                        ob.step = Step::World;
                    } else {
                        self.finish_onboarding(&ob);
                        return;
                    }
                }
                _ => {}
            },
            Step::World => match k.code {
                KeyCode::Enter => {
                    self.finish_onboarding(&ob);
                    return;
                }
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    let now = self.svc.now();
                    let started = match (&self.game, c) {
                        (Some(game), '0') => game
                            .genesis(dwa_idle::seeds::aquarium(), "app", "the built-in aquarium", now)
                            .map(|_| "the built-in aquarium is ready".to_string())
                            .map_err(|e| e.to_string()),
                        (Some(_), _) => match c.to_digit(10).and_then(|d| dwa_idle::seeds::SEEDS.get((d as usize).wrapping_sub(1))) {
                            Some(seed) => idle::spawn_detached(&["idle", "new", seed.name, "--quiet"])
                                .map(|_| format!("the keeper is building a {} (a minute or two)", seed.name))
                                .map_err(|e| e.to_string()),
                            None => Err("pick 1-5 or 0".into()),
                        },
                        (None, _) => Err("no world store".into()),
                    };
                    match started {
                        Ok(m) => {
                            self.finish_onboarding(&ob);
                            self.info(format!("{m} · pick a domain to start"));
                            return;
                        }
                        Err(e) => ob.error = Some(e),
                    }
                }
                _ => {}
            },
        }
        self.mode = Mode::Onboard(ob);
    }

    fn create(&mut self, ob: &mut Onboard, strategy: StrategyKind) {
        match self.svc.add_domain(&ob.name, strategy) {
            Ok(d) => {
                ob.created.push(d.name);
                ob.step = Step::More;
                self.refresh();
            }
            Err(e) => {
                ob.error = Some(e.to_string());
                ob.step = Step::Name;
            }
        }
    }

    fn finish_onboarding(&mut self, ob: &Onboard) {
        self.mode = Mode::Home;
        self.refresh();
        match ob.created.first() {
            Some(first) => self.info(format!("All set. Enter starts a focus session in {first}.")),
            None => self.info("Add a domain any time: dwa domain add work"),
        }
    }
}

pub fn draw(f: &mut Frame, app: &App, ob: &Onboard, area: Rect) {
    let accent = Style::default().fg(Color::Green).bold();
    let dim = Style::default().fg(Color::DarkGray);
    let key = |k: &str| Span::styled(format!("{k}  "), accent);
    let mut lines: Vec<Line> = Vec::new();
    let mut input_row: Option<u16> = None;
    match ob.step {
        Step::Name => {
            if ob.created.is_empty() {
                lines.push(Line::styled("WELCOME", accent));
                lines.push(Line::raw("Focus in sessions: 2 x 45 min of focus with breaks. Your focus is counted per domain."));
                lines.push(Line::raw(""));
            }
            lines.push(Line::styled("What do you want to focus on?", Style::default().bold()));
            lines.push(Line::styled("Name a domain: work, guitar, study...", dim));
            input_row = Some(lines.len() as u16);
            lines.push(Line::from(vec![Span::styled("> ", accent), Span::raw(ob.input.text.clone())]));
        }
        Step::Strategy => {
            lines.push(Line::styled(format!("HOW SHOULD {} WORK?", ob.name.to_uppercase()), accent));
            lines.push(Line::from(vec![key("1"), Span::raw("daily target")]));
            lines.push(Line::styled("   focus sessions per day; good for work", dim));
            lines.push(Line::from(vec![key("2"), Span::raw("comeback")]));
            lines.push(Line::styled("   no quota, a gentle ramp back after time away; good for hobbies", dim));
            lines.push(Line::from(vec![key("3"), Span::raw("free")]));
            lines.push(Line::styled("   just track", dim));
        }
        Step::Target => {
            lines.push(Line::styled(format!("{}: DAILY TARGET", ob.name.to_uppercase()), accent));
            lines.push(Line::raw("How many focus sessions a day?"));
            lines.push(Line::styled("one session is about 2 hours; you can change today's target any time with + and -", dim));
            input_row = Some(lines.len() as u16);
            lines.push(Line::from(vec![Span::styled("> ", accent), Span::raw(ob.input.text.clone())]));
        }
        Step::More => {
            if let Some(d) = app.ov.as_ref().and_then(|o| o.rows.iter().find(|r| Some(&r.domain.name) == ob.created.last())) {
                let what = match d.today.target_fu {
                    Some(t) => format!("{} FS a day", fmt_fs(t)),
                    None => d.strategy.name().to_string(),
                };
                lines.push(Line::styled(format!("+ {} added ({what})", d.domain.name), accent));
            }
            lines.push(Line::raw(""));
            lines.push(Line::raw("Add another domain?"));
            lines.push(Line::from(vec![key("y"), Span::raw("yes   "), key("n"), Span::raw("no")]));
        }
        Step::World => {
            lines.push(Line::styled("ONE MORE THING (optional)", accent));
            lines.push(Line::raw("A small ASCII world can live beside your timer and grow as you focus. An agent builds it from a theme."));
            lines.push(Line::raw(""));
            for (i, s) in dwa_idle::seeds::SEEDS.iter().enumerate() {
                lines.push(Line::from(vec![key(&(i + 1).to_string()), Span::raw(s.name)]));
            }
            lines.push(Line::from(vec![key("0"), Span::raw("built-in aquarium (no agent)")]));
            lines.push(Line::from(vec![key("enter"), Span::raw("skip")]));
        }
    }
    if let Some(e) = &ob.error {
        lines.push(Line::raw(""));
        lines.push(Line::styled(e.clone(), Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)));
    }
    // Wrapping shifts rows, so place the cursor by counting wrapped rows before the input.
    let w = area.width.max(1) as usize;
    let rows_before = |n: u16| -> u16 {
        lines.iter().take(n as usize).map(|l| (l.width().max(1).div_ceil(w)) as u16).sum()
    };
    let cursor = input_row.map(rows_before);
    f.render_widget(Paragraph::new(lines.clone()).wrap(Wrap { trim: false }), area);
    if let Some(row) = cursor {
        let col = 2 + ob.input.text[..ob.input.cursor].chars().count() as u16;
        if row < area.height && col < area.width {
            f.set_cursor_position(Position { x: area.x + col, y: area.y + row });
        }
    }
}

pub fn hints(ob: &Onboard) -> &'static str {
    match ob.step {
        Step::Name | Step::Target => "enter next · esc skip setup",
        Step::Strategy => "1 2 3 choose · backspace back · esc skip",
        Step::More => "y / n",
        Step::World => "1-5 or 0 · enter skip",
    }
}
