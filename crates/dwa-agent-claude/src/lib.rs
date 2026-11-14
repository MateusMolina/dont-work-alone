//! [`AgentBackend`] using the `claude` CLI headlessly.
//!
//! First turn: `claude -p --session-id <uuid> ...`; later turns: `claude -p --resume <uuid> ...`.
//! Replies use structured output (`--json-schema`), and no tools are enabled: the agent can
//! only propose decisions, which the core validates and performs.

use dwa_core::agent::{AgentBackend, AgentReply, AgentRequest};
use dwa_core::{Error, Result};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

/// What a streaming turn has produced so far (characters, cumulative).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Thinking(usize),
    Writing(usize),
}

pub struct ClaudeCli {
    pub command: String,
    pub model: Option<String>,
}

impl Default for ClaudeCli {
    fn default() -> Self {
        ClaudeCli { command: "claude".into(), model: None }
    }
}

impl ClaudeCli {
    pub fn new(command: Option<String>, model: Option<String>) -> Self {
        ClaudeCli { command: command.filter(|c| !c.trim().is_empty()).unwrap_or_else(|| "claude".into()), model }
    }

    fn args(&self, req: &AgentRequest, conversation: &str, schema: &Value) -> Vec<String> {
        self.args_with(req, conversation, schema, false)
    }

    fn args_with(&self, req: &AgentRequest, conversation: &str, schema: &Value, stream: bool) -> Vec<String> {
        let mut a: Vec<String> = vec!["-p".into(), "--output-format".into()];
        if stream {
            a.extend(["stream-json".into(), "--verbose".into(), "--include-partial-messages".into()]);
        } else {
            a.push("json".into());
        }
        a.extend([
            "--json-schema".into(),
            schema.to_string(),
            "--tools".into(),
            String::new(),
            "--system-prompt".into(),
            req.system.clone(),
        ]);
        match &req.conversation {
            Some(_) => a.extend(["--resume".into(), conversation.to_string()]),
            None => a.extend(["--session-id".into(), conversation.to_string()]),
        }
        if let Some(m) = &self.model {
            a.extend(["--model".into(), m.clone()]);
        }
        a
    }

    fn spawn(&self, args: Vec<String>, message: &str) -> Result<std::process::Child> {
        let mut child = Command::new(&self.command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                Error::Agent(format!(
                    "can't run '{}' ({e}). Install Claude Code or set `dwa config set agent.command <path>`",
                    self.command
                ))
            })?;
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(message.as_bytes())
            .map_err(|e| Error::Agent(format!("can't talk to claude: {e}")))?;
        Ok(child)
    }

    /// Like [`AgentBackend::turn_json`], reporting what the model has produced so far while it
    /// works (`stream-json` output). A long turn (the keeper building a world can take minutes)
    /// then shows it is alive.
    pub fn turn_json_streaming(&self, req: &AgentRequest, schema: &Value, on: &mut dyn FnMut(Stream)) -> Result<(String, Value)> {
        let conversation = req.conversation.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut child = self.spawn(self.args_with(req, &conversation, schema, true), &req.message)?;
        // Read stderr on the side, so a chatty stderr can't block the process.
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let err_reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s);
            s
        });
        let mut result = None;
        let mut progress = StreamProgress::default();
        for line in BufReader::new(child.stdout.take().expect("stdout is piped")).lines() {
            let Ok(line) = line else { break };
            if let Some(p) = progress.feed(&line) {
                on(p);
            }
            if line.starts_with('{') && serde_json::from_str::<Value>(&line).is_ok_and(|v| v.get("type").and_then(Value::as_str) == Some("result")) {
                result = Some(line);
            }
        }
        let status = child.wait().map_err(|e| Error::Agent(e.to_string()))?;
        let err = err_reader.join().unwrap_or_default();
        match result {
            Some(line) => Ok((conversation, parse_json(&line)?)),
            None if !status.success() => Err(Error::Agent(format!("claude failed: {}", err.trim()))),
            None => Err(Error::Agent("claude ended without a result".into())),
        }
    }
}

/// Counts what a `stream-json` turn has produced from its partial messages.
#[derive(Default)]
struct StreamProgress {
    thinking: usize,
    writing: usize,
}

impl StreamProgress {
    fn feed(&mut self, line: &str) -> Option<Stream> {
        let v: Value = serde_json::from_str(line).ok()?;
        if v.get("type").and_then(Value::as_str) != Some("stream_event") {
            return None;
        }
        let delta = v.get("event")?.get("delta")?;
        let text = |k: &str| delta.get(k).and_then(Value::as_str).map_or(0, |s| s.chars().count());
        match delta.get("type").and_then(Value::as_str)? {
            "thinking_delta" => {
                self.thinking += text("thinking");
                Some(Stream::Thinking(self.thinking))
            }
            "input_json_delta" | "text_delta" => {
                self.writing += text("partial_json") + text("text");
                Some(Stream::Writing(self.writing))
            }
            _ => None,
        }
    }
}

/// Extracts the coach reply from `claude -p --output-format json` output.
pub fn parse_output(stdout: &str) -> Result<AgentReply> {
    AgentReply::from_json(&parse_json(stdout)?)
}

/// Extracts the structured JSON from `claude -p --output-format json` output.
pub fn parse_json(stdout: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| Error::Agent(format!("claude printed something that is not JSON ({e})")))?;
    if v.get("is_error").and_then(Value::as_bool) == Some(true) {
        let msg = v.get("result").and_then(Value::as_str).unwrap_or("unknown error");
        return Err(Error::Agent(msg.to_string()));
    }
    if let Some(s) = v.get("structured_output").filter(|s| s.is_object()) {
        return Ok(s.clone());
    }
    // Fallback: the result text itself may be the JSON object.
    let text = v.get("result").and_then(Value::as_str).unwrap_or_default();
    serde_json::from_str(text).map_err(|_| Error::Agent("claude did not return a structured reply".into()))
}

impl AgentBackend for ClaudeCli {
    fn turn_json(&self, req: &AgentRequest, schema: &Value) -> Result<(String, Value)> {
        let conversation = req.conversation.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let child = self.spawn(self.args(req, &conversation, schema), &req.message)?;
        let out = child.wait_with_output().map_err(|e| Error::Agent(e.to_string()))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() && stdout.trim().is_empty() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(Error::Agent(format!("claude failed: {}", err.trim())));
        }
        Ok((conversation, parse_json(&stdout)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_output() {
        let out = r#"{"type":"result","is_error":false,"session_id":"x","result":"{}",
            "structured_output":{"message":"Hi","decisions":[{"text":"Do it"}],"tags":["flow"]}}"#;
        let r = parse_output(out).unwrap();
        assert_eq!(r.message, "Hi");
        assert_eq!(r.decisions.len(), 1);
        assert_eq!(r.tags, vec!["flow"]);
    }

    #[test]
    fn falls_back_to_result_text_and_reports_errors() {
        let out = r#"{"is_error":false,"result":"{\"message\":\"ok\",\"decisions\":[],\"tags\":[]}"}"#;
        assert_eq!(parse_output(out).unwrap().message, "ok");
        let err = r#"{"is_error":true,"result":"rate limited"}"#;
        assert!(parse_output(err).unwrap_err().to_string().contains("rate limited"));
    }

    #[test]
    fn stream_progress_counts_partial_output() {
        let mut p = StreamProgress::default();
        let ev = |delta: &str| format!(r#"{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{delta}}}}}"#);
        assert_eq!(p.feed(r#"{"type":"system","subtype":"init"}"#), None);
        assert_eq!(p.feed(&ev(r#"{"type":"thinking_delta","thinking":"hmm"}"#)), Some(Stream::Thinking(3)));
        assert_eq!(p.feed(&ev(r#"{"type":"input_json_delta","partial_json":"{\"n\": 3"}"#)), Some(Stream::Writing(7)));
        assert_eq!(p.feed(&ev(r#"{"type":"input_json_delta","partial_json":"}"}"#)), Some(Stream::Writing(8)));
        assert!(c_args_stream().iter().any(|a| a == "stream-json"));
    }

    fn c_args_stream() -> Vec<String> {
        let req = AgentRequest { conversation: None, system: "s".into(), message: "m".into() };
        ClaudeCli::default().args_with(&req, "x", &serde_json::json!({}), true)
    }

    #[test]
    fn resume_uses_same_conversation() {
        let c = ClaudeCli::default();
        let req = AgentRequest { conversation: Some("abc".into()), system: "s".into(), message: "m".into() };
        let a = c.args(&req, "abc", &serde_json::json!({}));
        assert!(a.windows(2).any(|w| w[0] == "--resume" && w[1] == "abc"));
        let req = AgentRequest { conversation: None, ..req };
        let a = c.args(&req, "new", &serde_json::json!({}));
        assert!(a.windows(2).any(|w| w[0] == "--session-id" && w[1] == "new"));
    }
}
