//! Reads agent session transcripts for the history popover.
//!
//! Claude Code and Codex store JSONL; OpenCode stores messages in SQLite (the
//! same `sqlite3` CLI the session scanner already uses).

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::VaultRow;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
    Tool,
    Event,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Role::User => "你",
            Role::Assistant => "代理",
            Role::System => "系统",
            Role::Tool => "工具",
            Role::Event => "事件",
        }
    }
}

#[derive(Clone)]
pub struct Turn {
    pub role: Role,
    pub text: String,
}

#[derive(Clone)]
pub enum LoadState {
    Loading,
    Ready(Vec<Turn>),
    Missing,
    Failed(String),
}

const MAX_TURNS: usize = 500;
const MAX_TURN_CHARS: usize = 40_000;

pub fn load(row: &VaultRow) -> LoadState {
    let kind = row.kind.to_ascii_lowercase();
    if kind.contains("opencode") {
        return load_opencode(&row.session);
    }
    let path = row
        .path
        .clone()
        .or_else(|| find_session_file(&kind, &row.session));
    match path {
        Some(path) if path.is_file() => load_jsonl(&path, kind.contains("codex")),
        _ => LoadState::Missing,
    }
}

fn load_jsonl(path: &Path, codex: bool) -> LoadState {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return LoadState::Missing,
    };
    let reader = BufReader::new(file);
    let mut turns = Vec::new();
    for line in reader.lines() {
        if turns.len() >= MAX_TURNS {
            break;
        }
        let Ok(line) = line else {
            continue;
        };
        if line.len() > 2_500_000 {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let turn = if codex {
            parse_codex(&value)
        } else {
            parse_claude(&value)
        };
        if let Some(turn) = turn {
            if !turn.text.is_empty() {
                turns.push(turn);
            }
        }
    }
    LoadState::Ready(coalesce(turns))
}

fn parse_claude(value: &Value) -> Option<Turn> {
    if value.get("isMeta").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let kind = value.get("type").and_then(Value::as_str)?;
    if kind != "user" && kind != "assistant" {
        return None;
    }
    let message = value.get("message");
    let raw_role = message
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        .unwrap_or(kind);
    let role = match raw_role {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "system" => Role::System,
        _ => return None,
    };
    let content = message
        .and_then(|m| m.get("content"))
        .or_else(|| value.get("content"))?;
    let text = text_blocks(content);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let text = if role == Role::User {
        clean_claude_user(text)?
    } else {
        text.to_string()
    };
    Some(Turn {
        role,
        text: truncate(text),
    })
}

fn parse_codex(value: &Value) -> Option<Turn> {
    if value.get("type").and_then(Value::as_str) != Some("response_item") {
        return None;
    }
    let payload = value.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let role = match payload.get("role").and_then(Value::as_str)? {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => return None,
    };
    let text = text_blocks(payload.get("content")?);
    let text = text.trim();
    if text.is_empty()
        || text.starts_with("<environment_context>")
        || text.starts_with("<skills_instructions>")
        || text.starts_with("<multi_agent_mode>")
    {
        return None;
    }
    Some(Turn {
        role,
        text: truncate(text.to_string()),
    })
}

fn text_blocks(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(text) => Some(text.clone()),
                Value::Object(object) => {
                    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
                    matches!(kind, "text" | "input_text" | "output_text")
                        .then(|| object.get("text").and_then(Value::as_str))
                        .flatten()
                        .map(str::to_string)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(object) => {
            let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "text" | "input_text" | "output_text") {
                object
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

/// Claude wraps slash commands and synthetic prompts in tags; show the human
/// text instead of the envelope.
fn clean_claude_user(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<system-reminder>")
        || trimmed.starts_with("<local-command-")
    {
        return None;
    }
    if let Some(name) = tag_value(trimmed, "command-name") {
        let mut parts = vec![name];
        if let Some(message) = tag_value(trimmed, "command-message") {
            if !message.eq_ignore_ascii_case(parts[0].trim_start_matches('/')) {
                parts.push(message);
            }
        }
        if let Some(args) = tag_value(trimmed, "command-args") {
            parts.push(args);
        }
        return Some(parts.join(" "));
    }
    Some(trimmed.to_string())
}

fn tag_value(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    let value = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!value.is_empty()).then_some(value)
}

fn coalesce(turns: Vec<Turn>) -> Vec<Turn> {
    let mut output: Vec<Turn> = Vec::new();
    for mut turn in turns {
        turn.text = clean_markdown(&turn.text);
        if let Some(last) = output.last_mut() {
            if last.role == turn.role {
                last.text.push_str("\n\n");
                last.text.push_str(&turn.text);
                if last.text.chars().count() > MAX_TURN_CHARS {
                    last.text = truncate(std::mem::take(&mut last.text));
                }
                continue;
            }
        }
        output.push(turn);
    }
    output.truncate(MAX_TURNS);
    output
}

/// The popover is a plain-text transcript, but agent messages contain
/// Markdown markers. Strip the noisy ones while keeping bullets, tables and
/// code content readable.
fn clean_markdown(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            continue;
        }
        let mut line = line.to_string();
        let hashes = line.chars().take_while(|ch| *ch == '#').count();
        if hashes > 0 && line.chars().nth(hashes) == Some(' ') {
            line = line.chars().skip(hashes + 1).collect();
        }
        line = line.replace("**", "").replace("__", "").replace('`', "");
        out.push_str(&line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn truncate(text: String) -> String {
    if text.chars().count() <= MAX_TURN_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(MAX_TURN_CHARS).collect();
    cut.push_str("\n\n…（内容过长，已截断）");
    cut
}

fn load_opencode(session: &str) -> LoadState {
    let Some(home) = std::env::var_os("HOME") else {
        return LoadState::Missing;
    };
    let db = PathBuf::from(home).join(".local/share/opencode/opencode.db");
    if !db.is_file() {
        return LoadState::Missing;
    }
    let new_schema = query(
        &db,
        "select count(*) from sqlite_master where type='table' and name='session_message';",
    )
    .map(|out| out.trim() != "0")
    .unwrap_or(false);
    if new_schema {
        load_opencode_new(&db, session)
    } else {
        load_opencode_old(&db, session)
    }
}

fn load_opencode_new(db: &Path, session: &str) -> LoadState {
    let sql = format!(
        "select m.id, m.type, ifnull(m.data,''), ifnull(p.type,''), ifnull(p.data,'') \
         from session_message m left join session_part p on p.message_id=m.id \
         where m.session_id={} and m.type in ('user','assistant','system') \
         order by m.time_created, m.seq, p.ordinal;",
        sql_quote(session)
    );
    let text = match query(db, &sql) {
        Ok(text) => text,
        Err(error) => return LoadState::Failed(error),
    };
    let mut turns = Vec::new();
    let mut current: Option<(Role, String)> = None;
    let mut current_id: Option<String> = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split('\u{1f}').collect();
        if parts.len() < 5 {
            continue;
        }
        if current_id.as_deref() != Some(parts[0]) {
            if let Some((role, text)) = current.take() {
                push_turn(&mut turns, role, text);
            }
            current_id = Some(parts[0].to_string());
            let role = match parts[1] {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                "system" => Role::System,
                _ => continue,
            };
            current = Some((role, message_text(parts[2])));
        }
        if parts[3] == "text" {
            if let Ok(value) = serde_json::from_str::<Value>(parts[4]) {
                if let Some(text) = value.get("text").and_then(Value::as_str) {
                    if let Some((_, buffer)) = current.as_mut() {
                        if !buffer.is_empty() {
                            buffer.push_str("\n\n");
                        }
                        buffer.push_str(text);
                    }
                }
            }
        }
    }
    if let Some((role, text)) = current {
        push_turn(&mut turns, role, text);
    }
    LoadState::Ready(coalesce(turns))
}

fn load_opencode_old(db: &Path, session: &str) -> LoadState {
    let sql = format!(
        "select ifnull(m.data,''), ifnull(p.data,'') \
         from message m left join part p on p.message_id=m.id \
         where m.session_id={} order by m.time_created, m.id, p.time_created, p.id;",
        sql_quote(session)
    );
    let text = match query(db, &sql) {
        Ok(text) => text,
        Err(error) => return LoadState::Failed(error),
    };
    let mut turns = Vec::new();
    let mut current: Option<(Role, String)> = None;
    for line in text.lines() {
        let mut parts = line.splitn(2, '\u{1f}');
        let message = parts.next().unwrap_or("");
        let part = parts.next().unwrap_or("");
        let role = serde_json::from_str::<Value>(message)
            .ok()
            .and_then(|value| {
                value
                    .get("role")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .and_then(|role| match role.as_str() {
                "user" => Some(Role::User),
                "assistant" => Some(Role::Assistant),
                "system" => Some(Role::System),
                _ => None,
            });
        let Some(role) = role else {
            continue;
        };
        if current.as_ref().map(|(role, _)| *role) != Some(role) {
            if let Some((role, text)) = current.take() {
                push_turn(&mut turns, role, text);
            }
            current = Some((role, String::new()));
        }
        let value = serde_json::from_str::<Value>(part).ok();
        if value
            .as_ref()
            .and_then(|value| value.get("type"))
            .and_then(Value::as_str)
            == Some("text")
        {
            if let Some(text) = value
                .as_ref()
                .and_then(|value| value.get("text"))
                .and_then(Value::as_str)
            {
                if let Some((_, buffer)) = current.as_mut() {
                    if !buffer.is_empty() {
                        buffer.push_str("\n\n");
                    }
                    buffer.push_str(text);
                }
            }
        }
    }
    if let Some((role, text)) = current {
        push_turn(&mut turns, role, text);
    }
    LoadState::Ready(coalesce(turns))
}

/// Some OpenCode messages carry their prompt in `session_message.data`
/// instead of a `session_part` (user turns usually have no parts).
fn message_text(data: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return String::new();
    };
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    value.get("content").map(text_blocks).unwrap_or_default()
}

fn push_turn(turns: &mut Vec<Turn>, role: Role, text: String) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    turns.push(Turn {
        role,
        text: truncate(text.to_string()),
    });
}

fn sql_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn query(db: &Path, sql: &str) -> Result<String, String> {
    let output = Command::new("sqlite3")
        .arg("-separator")
        .arg("\u{1f}")
        .arg(db)
        .arg(sql)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if message.is_empty() {
            "sqlite3 查询失败".to_string()
        } else {
            message
        })
    }
}

fn find_session_file(kind: &str, session: &str) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let (root, max_depth) = if kind.contains("codex") {
        (home.join(".codex/sessions"), 6)
    } else {
        (home.join(".claude/projects"), 3)
    };
    let target = format!("{session}.jsonl");
    let mut stack = vec![(root, 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > max_depth {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if path.file_name().and_then(|name| name.to_str()) == Some(target.as_str()) {
                return Some(path);
            }
        }
    }
    None
}
