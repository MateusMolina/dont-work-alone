//! `dwa route` and what goes with it (::route): the models file, and what is left of each pool.

use crate::{cmd, paths, subagent, Svc};
use anyhow::{bail, Result};
use dwa_core::time::rfc3339;
use dwa_route::{models, quota, route, Routed};
use std::path::PathBuf;

/// Thousands of tokens to read above which another agent reads first.
const MUCH: u64 = 150;

fn models_file() -> Result<PathBuf> {
    Ok(paths::config_file()?.with_file_name("models.toml"))
}

/// Whether a subagent of this type only stands in for a tool. A models file that
/// cannot be read lets none through that the one dwa comes with does not.
pub fn needs_no_route(kind: &str) -> bool {
    models::needs_no_route(models_file().ok().as_deref(), kind)
}

/// How to give a task away.
const BRIEF: &str = "brief: say what to do and why, by reference or excerpt; the files to touch, and where; the check that tells done from not;
       and to report in under 200 words. A computation of more than a few minutes is to be handed back as a command to run.";

pub struct Task {
    pub answer: Option<String>,
    pub kind: Option<String>,
    pub reading: Option<u64>,
    pub run: Option<String>,
}

pub fn route(svc: &Svc, t: Task) -> Result<()> {
    let (answer, kind) = route::answer_and_kind(t.answer.as_deref(), t.kind.as_deref())?;
    if answer == "person" {
        println!("{}", for_person());
        return Ok(());
    }
    let old = match (answer.as_str(), &t.run) {
        ("warm", None) => bail!("dwa route warm --kind {kind} --run <id>: name the run whose subagent goes on (`dwa runs --json` lists them)"),
        ("warm", Some(id)) => Some(svc.run_of(id)?),
        _ => None,
    };
    let models = models::load(&models_file()?)?;
    // Both ask the programs, and take their time.
    let (quota, outdated) = std::thread::scope(|s| {
        let outdated = s.spawn(|| models::outdated(&models));
        (quota::quota(), outdated.join().unwrap_or_default())
    });
    let left = |pool: &str| quota.of(pool);
    let agent = cmd::own_agent(svc)?;
    let done = match (answer.as_str(), &old) {
        ("meaning" | "small", _) => {
            println!("do it yourself: {}", route::ANSWERS.iter().find(|(a, _)| *a == answer).map_or("", |(_, what)| what));
            None
        }
        (_, Some(old)) => {
            for c in svc.runs()?.iter().filter(|v| v.run.id == old.id).flat_map(|v| &v.agents).filter_map(|a| a.agent.as_deref()) {
                subagent::free(svc, c)?;
            }
            let routed = svc.route_warm(&old.id, &kind, agent.as_deref(), &left)?;
            if routed.is_none() {
                println!("too little is left of {} for the subagent of run {} to go on: route the task again, with another answer than warm", old.pool.as_deref().unwrap_or("its pool"), old.id);
            }
            routed
        }
        _ => Some(svc.route(&answer, &kind, agent.as_deref(), &models.tiers, &left)?),
    };
    if let Some(r) = done {
        show(svc, &r, t.reading, old.map(|o| o.id));
    }
    println!("left: {quota}");
    if !outdated.is_empty() {
        println!("tell the person: the models file {} is out of date: {}", models_file()?.display(), outdated.join("; "));
    }
    Ok(())
}

/// How to open an agent that the person talks to (::person).
fn for_person() -> String {
    let [first, others @ ..] = dwa_provider::ALL.map(|p| p.talks());
    let others: String = others.iter().map(|o| format!(", or `{o}`")).collect();
    format!(
        "open it in a window of its own, without a route; dwa records nothing of it:
       tmux new-window -d -n <name> -c <folder> \"{first} 'Read <file> and go on from there with me'\"
       with `{first}`{others}, whichever the person wants; <file> says what they want, in their words, and what is known
       if it changes files, in a git worktree of its own
then:  tell the person the window, and leave the work to the two of them"
    )
}

fn show(svc: &Svc, r: &Routed, reading: Option<u64>, continues: Option<String>) {
    let run = &r.run;
    let usual = route::TIERS[r.usual];
    let moved = if run.answer != "warm" && usual != run.tier { format!(", not {usual}, by what came of earlier runs") } else { String::new() };
    let model = run.model.as_deref().unwrap_or(&run.tier);
    println!("run {}: {}, {} tier{moved}: {model} on {}", run.id, run.kind, run.tier, run.runner);
    println!("start: write what it has to do in a file, and run this in the folder it works in, in the background:\n       dwa run {} brief.md", run.id);
    println!("       while it works: dwa tell {} \"<message>\" sends it a message without stopping it", run.id);
    println!("       if it changes files, in a git worktree of its own: the person goes on in theirs");
    if let Some(old) = continues {
        println!("       the subagent of run {old} goes on: it has read the material");
    }
    if reading.is_some_and(|r| r > MUCH) && run.tier != route::TIERS[0] {
        println!("first: that is much to read; have a haiku subagent return the excerpts that matter (path:line), under a route of its own (mechanical), and work from them");
    }
    println!("{BRIEF}");
    let outcome = |run: &dwa_core::model::Run| format!("dwa outcome {} {}", run.id, route::OUTCOMES.join("|"));
    if run.answer != "mechanical" {
        println!("once you have checked what came back: {}", outcome(run));
        println!("       ok: taken as it was; fixed: taken after small fixes; redone: done again because it was not good enough");
    }
    for u in &r.unjudged {
        println!("not judged yet: {} on {}, routed {}: {}", u.kind, u.tier, &rfc3339(svc.clock(), u.at)[..16], outcome(u));
    }
}
