//! [`AgentBackend`] using the `claude` CLI headlessly.
//!
//! First turn: `claude -p --session-id <uuid> ...`; later turns: `claude -p --resume <uuid> ...`.
//! Replies use structured output (`--json-schema`), and no tools are enabled: the agent can
//! only propose decisions, which the core validates and performs.

use dwa_core::agent::{AgentBackend, AgentReply, AgentRequest};
use dwa_core::{Error, Result};
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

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
        let mut a: Vec<String> = vec![
            "-p".into(),
            "--output-format".into(),
            "json".into(),
            "--json-schema".into(),
            schema.to_string(),
            "--tools".into(),
            String::new(),
            "--system-prompt".into(),
            req.system.clone(),
        ];
        match &req.conversation {
            Some(_) => a.extend(["--resume".into(), conversation.to_string()]),
            None => a.extend(["--session-id".into(), conversation.to_string()]),
        }
        if let Some(m) = &self.model {
            a.extend(["--model".into(), m.clone()]);
        }
        a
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
        let mut child = Command::new(&self.command)
            .args(self.args(req, &conversation, schema))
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
            .write_all(req.message.as_bytes())
            .map_err(|e| Error::Agent(format!("can't talk to claude: {e}")))?;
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
