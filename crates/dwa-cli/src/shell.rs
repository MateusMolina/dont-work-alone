//! The programs a shell command runs. It reads the command as a POSIX
//! shell would, far enough to tell a program from a word that only mentions it: quotes,
//! here-documents, lists and pipes, substitutions, and programs that run another. What it
//! cannot tell, such as a program named by a variable, it leaves out.

use std::collections::VecDeque;

/// One word of a command, without its quotes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// Whether the shell puts something in it that is not known here, such as `$x`.
    pub open: bool,
}

/// How deep commands may stand in commands.
const DEEP: usize = 20;

/// Every command that `text` runs with the program `name`, as the words after it.
pub fn runs_of(text: &str, name: &str) -> Vec<Vec<Word>> {
    let mut found = Vec::new();
    for (words, depth) in commands(text, 0) {
        resolve(&words, name, depth, &mut found);
    }
    found
}

/// The commands in `text`, each with how deep it stands.
fn commands(text: &str, depth: usize) -> Vec<(Vec<Word>, usize)> {
    let mut p = Parser { chars: text.chars().collect(), at: 0, depth, found: Vec::new() };
    p.list(None);
    p.found
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    depth: usize,
    found: Vec<(Vec<Word>, usize)>,
}

impl Parser {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek(0)?;
        self.at += 1;
        Some(c)
    }

    fn eats(&mut self, s: &str) -> bool {
        let hit = s.chars().enumerate().all(|(i, c)| self.peek(i) == Some(c));
        if hit {
            self.at += s.chars().count();
        }
        hit
    }

    /// The commands up to `end`, or to the end of the text.
    fn list(&mut self, end: Option<char>) {
        if self.depth >= DEEP {
            self.at = self.chars.len();
            return;
        }
        self.depth += 1;
        let mut words: Vec<Word> = Vec::new();
        // The here-documents whose text starts at the next line: what ends each, and whether
        // tabs before it go.
        let mut here: VecDeque<(String, bool)> = VecDeque::new();
        while let Some(c) = self.peek(0) {
            match c {
                ' ' | '\t' | '\r' => self.at += 1,
                '\\' if self.peek(1) == Some('\n') => self.at += 2,
                '#' => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                '\n' => {
                    self.at += 1;
                    self.done(&mut words);
                    while let Some((end, tabs)) = here.pop_front() {
                        self.skip_here(&end, tabs);
                    }
                }
                ')' if end == Some(')') => {
                    self.at += 1;
                    break;
                }
                '(' if words.is_empty() && self.eats("((") => self.skip_arithmetic(),
                '&' if self.eats("&>") => {
                    self.eats(">");
                    self.redirect();
                }
                ';' | '&' | '|' | '(' | ')' => {
                    self.at += 1;
                    self.done(&mut words);
                }
                '<' if self.eats("<<<") => self.redirect(),
                '<' if self.eats("<<") => {
                    let tabs = self.eats("-");
                    self.blanks();
                    let end = self.word().text;
                    here.push_back((end, tabs));
                }
                '<' | '>' if self.peek(1) != Some('(') => {
                    // A number just before it, as in `2>`, was part of it.
                    let numbered = self.at > 0 && self.chars[self.at - 1].is_ascii_digit();
                    if numbered && words.last().is_some_and(|w| w.text.bytes().all(|b| b.is_ascii_digit())) {
                        words.pop();
                    }
                    self.at += 1;
                    let _ = self.eats(">") || self.eats("&") || self.eats("|");
                    self.redirect();
                }
                _ => {
                    let w = self.word();
                    // What follows the `f()` of a function is what it runs.
                    if !self.chars[..self.at].ends_with(&['(', ')']) {
                        words.push(w);
                    }
                }
            }
        }
        self.done(&mut words);
        self.depth -= 1;
    }

    fn done(&mut self, words: &mut Vec<Word>) {
        if !words.is_empty() {
            self.found.push((std::mem::take(words), self.depth));
        }
    }

    fn blanks(&mut self) {
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.at += 1;
        }
    }

    /// What a redirection reads or writes is no argument.
    fn redirect(&mut self) {
        self.blanks();
        if !matches!(self.peek(0), None | Some('\n' | ';' | '&' | '|' | ')')) {
            self.word();
        }
    }

    fn skip_here(&mut self, end: &str, tabs: bool) {
        while self.at < self.chars.len() {
            let mut line = String::new();
            while let Some(c) = self.next().filter(|c| *c != '\n') {
                line.push(c);
            }
            if end == if tabs { line.trim_start_matches('\t') } else { &line } {
                return;
            }
        }
    }

    /// Past the `))` of an arithmetic expression.
    fn skip_arithmetic(&mut self) {
        let mut open = 0;
        while let Some(c) = self.next() {
            match c {
                '(' => open += 1,
                ')' if open > 0 => open -= 1,
                ')' => {
                    self.eats(")");
                    return;
                }
                _ => {}
            }
        }
    }

    fn word(&mut self) -> Word {
        let start = self.at;
        let mut w = Word::default();
        while let Some(c) = self.peek(0) {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | ')' => break,
                '<' | '>' if self.peek(1) == Some('(') => {
                    self.at += 2;
                    self.list(Some(')'));
                    w.open = true;
                }
                '<' | '>' => break,
                // `f()`, or an array, whose words are no commands.
                '(' => {
                    self.at += 1;
                    let known = self.found.len();
                    self.list(Some(')'));
                    self.found.truncate(known);
                    w.open = true;
                }
                '\'' => {
                    self.at += 1;
                    while let Some(c) = self.next().filter(|c| *c != '\'') {
                        w.text.push(c);
                    }
                }
                '"' => {
                    self.at += 1;
                    self.quoted(&mut w);
                }
                '\\' => {
                    self.at += 1;
                    if let Some(c) = self.next().filter(|c| *c != '\n') {
                        w.text.push(c);
                    }
                }
                '$' if matches!(self.peek(1), Some('\'' | '"')) => self.at += 1,
                '$' | '`' => self.substitution(&mut w),
                _ => {
                    self.at += 1;
                    w.text.push(c);
                }
            }
        }
        if self.at == start {
            self.at += 1; // never stand still
        }
        w
    }

    fn quoted(&mut self, w: &mut Word) {
        while let Some(c) = self.peek(0) {
            match c {
                '"' => {
                    self.at += 1;
                    return;
                }
                '\\' => {
                    self.at += 1;
                    match self.next() {
                        Some('\n') | None => {}
                        Some(c @ ('$' | '`' | '"' | '\\')) => w.text.push(c),
                        Some(c) => w.text.extend(['\\', c]),
                    }
                }
                '$' | '`' => self.substitution(w),
                _ => {
                    self.at += 1;
                    w.text.push(c);
                }
            }
        }
    }

    /// `$...` or a backquoted command: what it puts in the word is not known.
    fn substitution(&mut self, w: &mut Word) {
        if self.eats("$((") {
            self.skip_arithmetic();
        } else if self.eats("$(") {
            self.list(Some(')'));
        } else if self.eats("${") {
            let mut open = 1;
            while let Some(c) = self.next() {
                match c {
                    '{' => open += 1,
                    '}' if open == 1 => break,
                    '}' => open -= 1,
                    _ => {}
                }
            }
        } else if self.eats("`") {
            let mut inner = String::new();
            while let Some(c) = self.next().filter(|c| *c != '`') {
                match (c, self.peek(0)) {
                    ('\\', Some(n @ ('`' | '\\' | '$'))) => {
                        self.at += 1;
                        inner.push(n);
                    }
                    _ => inner.push(c),
                }
            }
            self.found.extend(commands(&inner, self.depth));
        } else {
            self.at += 1; // the `$`
            let named = |c: char| c.is_ascii_alphanumeric() || c == '_';
            match self.peek(0) {
                Some(c) if named(c) => {
                    while self.peek(0).is_some_and(named) {
                        self.at += 1;
                    }
                }
                Some('?' | '!' | '@' | '*' | '#' | '$' | '-') => self.at += 1,
                _ => {
                    w.text.push('$');
                    return;
                }
            }
        }
        w.open = true;
    }
}

/// Words after which a command comes.
const BEFORE: [&str; 10] = ["if", "then", "else", "elif", "do", "while", "until", "!", "{", "coproc"];
const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "dash", "ksh", "fish"];

/// Of the programs that run another: their options that take an argument, and how many
/// arguments of their own come before the other's name.
fn wrapper(name: &str) -> Option<(&'static [&'static str], usize)> {
    Some(match name {
        "env" => (&["-u", "--unset", "-C", "--chdir", "-P"], 0),
        "timeout" | "gtimeout" => (&["-s", "--signal", "-k", "--kill-after"], 1),
        "nice" => (&["-n", "--adjustment"], 0),
        "stdbuf" => (&["-i", "-o", "-e", "--input", "--output", "--error"], 0),
        "sudo" | "doas" => (&["-u", "-g", "-h", "-p", "-C", "-T", "-U", "-D", "-R"], 0),
        "xargs" => (&["-I", "-n", "-P", "-L", "-s", "-d", "-E", "-a", "-J", "-R", "-S"], 0),
        "caffeinate" => (&["-t", "-w"], 0),
        "exec" => (&["-a"], 0),
        "time" => (&["-o", "-f"], 0),
        "ionice" => (&["-c", "-n", "-p"], 0),
        "nohup" | "setsid" | "command" | "builtin" | "unbuffer" => (&[], 0),
        _ => return None,
    })
}

/// Whether `w` sets a variable for the command after it.
fn assigns(w: &Word) -> bool {
    let name = w.text.split_once('=').map_or("", |(n, _)| n);
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The name of the program at `path`.
fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn joined(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

/// Adds to `found` the words after `name`, if the command `words` runs it, itself or through
/// another program.
fn resolve(mut words: &[Word], name: &str, depth: usize, found: &mut Vec<Vec<Word>>) {
    loop {
        while words.first().is_some_and(|w| assigns(w) || !w.open && BEFORE.contains(&w.text.as_str())) {
            words = &words[1..];
        }
        let Some((program, rest)) = words.split_first() else { return };
        // `$HOME/bin/agy` is known by its end, `$agy` is not.
        if program.open && !program.text.contains('/') {
            return;
        }
        let program = base(&program.text);
        if program == name {
            found.push(rest.to_vec());
            return;
        }
        // In a window of its own: a command in one word, or in the last ones.
        if program == "tmux" {
            for w in rest.iter().filter(|w| w.text.contains(' ')) {
                for (words, depth) in commands(&w.text, depth) {
                    resolve(&words, name, depth, found);
                }
            }
            found.extend(rest.iter().position(|w| base(&w.text) == name).map(|at| rest[at + 1..].to_vec()));
            return;
        }
        let text = if SHELLS.contains(&program) {
            given_to_shell(rest)
        } else if program == "eval" {
            Some(joined(rest))
        } else {
            None
        };
        if let Some(text) = text {
            for (words, depth) in commands(&text, depth) {
                resolve(&words, name, depth, found);
            }
            return;
        }
        let Some((valued, own)) = wrapper(program) else { return };
        let mut i = 0;
        while let Some(o) = rest.get(i).map(|w| w.text.as_str()).filter(|t| t.len() > 1 && t.starts_with('-')) {
            i += 1;
            match (program, o) {
                (_, "--") => break,
                // `command -v` only looks for a program.
                ("command", "-v" | "-V") => return,
                ("env", "-S" | "--split-string") => {
                    for (words, depth) in commands(&joined(&rest[i..]), depth) {
                        resolve(&words, name, depth, found);
                    }
                    return;
                }
                _ => i += usize::from(valued.contains(&o)),
            }
        }
        words = rest.get(i + own..).unwrap_or_default();
    }
}

/// The text a shell runs that is given `args`: the first after the options, when `-c` is among
/// them, alone or with others as in `-lc`.
fn given_to_shell(args: &[Word]) -> Option<String> {
    let mut args = args.iter();
    let mut runs = false;
    while let Some(w) = args.next() {
        let options = w.text.strip_prefix(['-', '+']).filter(|o| !o.is_empty());
        match options {
            Some(o) if o.starts_with('-') => {}
            Some(o) => {
                runs |= o.contains('c');
                if o.ends_with('o') {
                    args.next(); // `-euo pipefail`
                }
            }
            None => return runs.then(|| w.text.clone()),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agy(text: &str) -> Vec<String> {
        let show = |w: &Word| if w.open { format!("{}*", w.text) } else { w.text.clone() };
        runs_of(text, "agy").iter().map(|ws| ws.iter().map(show).collect::<Vec<_>>().join("|")).collect()
    }

    #[test]
    fn a_program_that_is_run() {
        for (text, args) in [
            ("agy -p hi", "-p|hi"),
            ("/x/bin/agy -p 'a b' --model=m", "-p|a b|--model=m"),
            ("~/.local/bin/agy -p hi", "-p|hi"),
            ("$HOME/bin/agy -p hi", "-p|hi"),
            ("cd x && A=1 agy -p hi >out 2>&1 &", "-p|hi"),
            ("cd x\nagy \\\n  -p hi &> out", "-p|hi"),
            ("cat brief.md | agy -p -", "-p|-"),
            ("env -u X A=b agy -p hi", "-p|hi"),
            ("nohup timeout -k 5 600 agy -p hi", "-p|hi"),
            ("timeout --signal=INT 10m nice -n 5 agy -p hi", "-p|hi"),
            ("bash -lc 'cd x; agy -p hi'", "-p|hi"),
            ("bash -euo pipefail -c 'agy -p hi'", "-p|hi"),
            ("sh -c \"agy -p \\\"a b\\\"\"", "-p|a b"),
            ("eval 'agy -p hi'", "-p|hi"),
            ("echo \"$(agy -p hi)\"", "-p|hi"),
            ("x=$(agy -p hi)", "-p|hi"),
            ("echo `agy -p hi`", "-p|hi"),
            ("(agy -p hi)", "-p|hi"),
            ("for f in a b; do agy -p hi; done", "-p|hi"),
            ("if true; then agy -p hi; fi", "-p|hi"),
            ("f() { agy -p hi; }", "-p|hi"),
            ("agy -p \"$(cat <<'EOF'\nit's (\nEOF\n)\" --model m", "-p|*|--model|m"),
            ("cat <<EOF >brief.md\ntext\nEOF\nagy -p \"$(cat brief.md)\"", "-p|*"),
            ("find . | xargs -n 1 agy -p", "-p"),
            ("echo $((1 + (2))); agy -p hi", "-p|hi"),
            ("agy -p hi # agy -p no", "-p|hi"),
        ] {
            assert_eq!(agy(text), [args], "{text}");
        }
        assert_eq!(agy("agy -p a & agy -p b; wait"), ["-p|a", "-p|b"]);
    }

    #[test]
    fn a_word_that_only_mentions_it() {
        for text in [
            "tmux -L t display -p x; cat > notes.md <<'EOF'\nagy -p is run\n agy -p hi\nEOF",
            "cat <<-EOF\n\tagy -p hi\n\tEOF\necho done",
            "echo agy -p hi",
            "args=(agy -p hi)",
            "git commit -m 'agy -p hi; agy -p'",
            "grep -rn \"agy -p\" .",
            "which agy; command -v agy",
            "ls ~/.gemini/agy",
            "echo hi > agy",
            "# agy -p hi",
            "sh script.sh -c 'agy -p hi'",
            "\"$agy\" -p hi",
            "python3 - <<< 'agy -p hi'",
            "magy -p hi; agy2 -p hi",
            "",
            "'",
            "$(",
            "<<",
        ] {
            assert_eq!(agy(text), [] as [&str; 0], "{text}");
        }
        // However deep, it ends.
        agy(&"$(".repeat(10_000));
        agy(&"sh -c 'eval `".repeat(200));
        agy(&"eval ".repeat(200));
    }
}
