//! Background work a Claude Code session is waiting for at its prompt, besides
//! shell commands and Monitors that run one (Claude Code reports those itself,
//! as its "shell" status) and subagents (their metadata files): Workflows, and
//! Monitors without a command, such as WebSocket ones. Claude Code keeps no
//! file for these, so they come from the transcript. The launch result names
//! the task, and a task notification with a status ends it.
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

/// A Workflow stopped from Claude Code's interface may leave no record, so one
/// stops counting after this long.
const WORKFLOW_LIMIT: u64 = 6 * 3600;
/// Monitor timeout when the call doesn't set one, and the most it can be.
const MONITOR_DEFAULT: u64 = 5 * 60;
const MONITOR_MAX: u64 = 30 * 60;
/// The expiry notice can arrive a little after the timeout.
const GRACE: u64 = 60;
/// Only lines that can launch, stop or end a task are parsed.
const NEEDLES: [&[u8]; 6] = [
    b"\"Monitor\"",
    b"\"Workflow\"",
    b"\"TaskStop\"",
    b"Monitor started (task ",
    b"Workflow launched",
    b"<task-notification>",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Monitor,
    Workflow,
}

#[derive(Default, Debug)]
pub struct Tasks {
    /// Launch calls waiting for their result: call id -> (kind, started, limit).
    calls: HashMap<String, (Kind, u64, u64)>,
    /// Running tasks: task id -> (started, counts until).
    running: HashMap<String, (u64, u64)>,
}

impl Tasks {
    pub fn line(&mut self, v: &Value) {
        if v["isSidechain"] == true {
            return;
        }
        match v["type"].as_str().unwrap_or("") {
            "assistant" => {
                let Some(at) = crate::waits::timestamp(v) else {
                    return;
                };
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] != "tool_use" {
                        continue;
                    }
                    let (Some(id), Some(name)) = (b["id"].as_str(), b["name"].as_str()) else {
                        continue;
                    };
                    let input = &b["input"];
                    match name {
                        // A persistent Monitor is a watch, not something to wait for.
                        "Monitor" if input["persistent"] != true => {
                            let ms = input["timeout_ms"]
                                .as_u64()
                                .or_else(|| input["timeout_ms"].as_str()?.parse().ok());
                            let limit =
                                ms.map_or(MONITOR_DEFAULT, |ms| (ms / 1000).min(MONITOR_MAX));
                            self.calls.insert(id.into(), (Kind::Monitor, at, limit));
                        }
                        "Workflow" => {
                            self.calls
                                .insert(id.into(), (Kind::Workflow, at, WORKFLOW_LIMIT));
                        }
                        "TaskStop" => {
                            if let Some(task) = input["task_id"].as_str() {
                                self.running.remove(task);
                            }
                        }
                        _ => (),
                    }
                }
            }
            "user" => match &v["message"]["content"] {
                Value::String(text) => self.notification(text),
                Value::Array(parts) => {
                    for b in parts {
                        if b["type"] == "tool_result" {
                            self.result(b);
                        } else if let Some(text) = b["text"].as_str() {
                            self.notification(text);
                        }
                    }
                }
                _ => (),
            },
            // Notifications queued while the session was busy.
            "attachment" => {
                if let Some(text) = v["attachment"]["prompt"].as_str() {
                    self.notification(text);
                }
            }
            _ => (),
        }
    }
    fn result(&mut self, block: &Value) {
        let Some((kind, at, limit)) = block["tool_use_id"]
            .as_str()
            .and_then(|id| self.calls.remove(id))
        else {
            return;
        };
        if block["is_error"] == true {
            return;
        }
        let text = match &block["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return,
        };
        if let Some(task) = launched(kind, &text) {
            self.running.insert(task, (at, at + limit + GRACE));
        }
    }
    /// A notification with a status means the task has ended. Monitor events
    /// carry no status, except that a Monitor's expiry arrives as an event.
    fn notification(&mut self, text: &str) {
        for block in text.split("<task-notification>").skip(1) {
            let block = block.split("</task-notification>").next().unwrap_or(block);
            if !block.contains("<status>") && !block.contains("<event>[Monitor expired") {
                continue;
            }
            for id in block.split("<task-id>").skip(1) {
                if let Some((id, _)) = id.split_once("</task-id>") {
                    self.running.remove(id.trim());
                }
            }
        }
    }
    /// Whether a task started at or after `since` is still running at `at`.
    /// Tasks from before `since` died with an earlier Claude Code process.
    pub fn busy(&self, since: u64, at: u64) -> bool {
        self.running
            .values()
            .any(|(started, until)| *started >= since && at < *until)
    }
}

/// The task id in a launch result. Monitors that stop right after the reply
/// in some modes don't count.
fn launched(kind: Kind, text: &str) -> Option<String> {
    let id = match kind {
        Kind::Monitor => {
            let rest = text.split_once("Monitor started (task ")?.1;
            if rest.contains("persistent")
                || rest.contains("stop soon after your reply")
                || rest.contains("stopped a few minutes after your reply")
            {
                return None;
            }
            rest.split([',', ')']).next()?
        }
        Kind::Workflow => text
            .split_once("Workflow launched")?
            .1
            .split_once("Task ID: ")?
            .1
            .split_whitespace()
            .next()?,
    };
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_string())
}

#[derive(Default)]
struct Scan {
    offset: u64,
    tasks: Tasks,
}
/// Read whatever the transcript gained since the last call. A launch can be
/// hours back, so the whole file is read once and then followed.
fn advance(path: &Path, scan: &mut Scan) -> Option<()> {
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len < scan.offset {
        *scan = Scan::default();
    }
    if len == scan.offset {
        return Some(());
    }
    file.seek(SeekFrom::Start(scan.offset)).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).ok()?;
        // Stop at the end, or at a line still being written.
        if read == 0 || line.last() != Some(&b'\n') {
            return Some(());
        }
        scan.offset += read as u64;
        if NEEDLES
            .iter()
            .any(|n| line.windows(n.len()).any(|w| w == *n))
        {
            if let Ok(v) = serde_json::from_slice::<Value>(&line) {
                scan.tasks.line(&v);
            }
        }
    }
}
/// Whether the session with this transcript is running a Monitor or Workflow
/// started at or after `since`.
pub fn busy(path: &Path, since: u64, at: u64) -> bool {
    static SCANS: OnceLock<Mutex<HashMap<PathBuf, Scan>>> = OnceLock::new();
    let mut scans = SCANS.get_or_init(Default::default).lock().unwrap();
    let scan = scans.entry(path.to_path_buf()).or_default();
    advance(path, scan);
    scan.tasks.busy(since, at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value, time: &str) -> Value {
        json!({"type":"assistant","timestamp":time,"message":{"content":[{"type":"tool_use","id":id,"name":name,"input":input}]}})
    }
    fn result(id: &str, text: &str) -> Value {
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":text}]}})
    }
    fn tasks(lines: &[Value]) -> Tasks {
        let mut t = Tasks::default();
        for v in lines {
            t.line(v);
        }
        t
    }
    // 1970-01-01T00:16:40Z is 1000 s.
    const AT: &str = "1970-01-01T00:16:40Z";

    #[test]
    fn a_monitor_counts_until_it_ends_or_expires() {
        let launch = [
            call("m", "Monitor", json!({"command":"tail","timeout_ms":"600000"}), AT),
            result("m", "Monitor started (task bmon12345, expires in 10m unless the source ends first; you get one notice at expiry). You will be notified on each event."),
        ];
        let t = tasks(&launch);
        assert!(t.busy(900, 1100));
        assert!(t.busy(900, 1000 + 600 + 59));
        assert!(!t.busy(900, 1000 + 600 + 60), "expired");
        assert!(!t.busy(1001, 1100), "started by an earlier process");
        // Claude Code caps a Monitor at 30 minutes, and defaults to 5.
        for (input, limit) in [
            (json!({"command":"tail","timeout_ms":3600000}), MONITOR_MAX),
            (json!({"command":"tail"}), MONITOR_DEFAULT),
        ] {
            let t = tasks(&[
                call("m", "Monitor", input, AT),
                result(
                    "m",
                    "Monitor started (task bmon12345, expires in 5m unless the source ends first).",
                ),
            ]);
            assert!(t.busy(0, 1000 + limit + GRACE - 1));
            assert!(!t.busy(0, 1000 + limit + GRACE));
        }
        // An event keeps it running; a status ends it.
        let event = json!({"type":"user","message":{"content":"<task-notification>\n<task-id>bmon12345</task-id>\n<summary>Monitor event: \"x\"</summary>\n<event>progress 1/9</event>\n</task-notification>"}});
        let mut t = tasks(&launch);
        t.line(&event);
        assert!(t.busy(900, 1100));
        let ended = json!({"type":"user","message":{"content":"<task-notification>\n<task-id>bmon12345</task-id>\n<status>completed</status>\n<summary>Monitor \"x\" stream ended</summary>\n</task-notification>"}});
        t.line(&ended);
        assert!(!t.busy(900, 1100));
        // Its expiry notice is an event too.
        let mut t = tasks(&launch);
        t.line(&json!({"type":"user","message":{"content":"<task-notification> <task-id>bmon12345</task-id> <summary>Monitor event: \"x\"</summary> <event>[Monitor expired after 10m with 5 events delivered. Re-arm it if you still need the watch.]</event> </task-notification>"}}));
        assert!(!t.busy(900, 1100));
        // So does TaskStop.
        let mut t = tasks(&launch);
        t.line(&call("s", "TaskStop", json!({"task_id":"bmon12345"}), AT));
        assert!(!t.busy(900, 1100));
    }
    #[test]
    fn watches_and_monitors_that_stop_after_the_reply_do_not_count() {
        let t = tasks(&[
            call("a", "Monitor", json!({"command":"tail","persistent":true}), AT),
            result("a", "Monitor started (task bpersist1, persistent — runs until TaskStop or session end). You will be notified on each event."),
            call("b", "Monitor", json!({"command":"tail"}), AT),
            result("b", "Monitor started (task bshort123, expires in 30m unless the command exits first, and may stop soon after your reply). Keep working."),
        ]);
        assert!(!t.busy(0, 1100));
    }
    #[test]
    fn a_workflow_counts_until_its_notification() {
        let launch = [
            call("w", "Workflow", json!({"script":"export const meta = {}"}), AT),
            result("w", "Workflow launched in background. Task ID: wflow1234\n\nYou will be notified when it completes."),
        ];
        let mut t = tasks(&launch);
        assert!(t.busy(0, 1000 + 5 * 3600));
        assert!(!t.busy(0, 1000 + WORKFLOW_LIMIT + GRACE), "given up on");
        // Notifications queued while busy arrive as attachments.
        t.line(&json!({"type":"attachment","attachment":{"type":"queued_command","prompt":"<task-notification>\n<task-id>wflow1234</task-id>\n<status>failed</status>\n</task-notification>"}}));
        assert!(!t.busy(0, 1100));
    }
    #[test]
    fn quoted_launch_text_and_failed_launches_are_ignored() {
        let t = tasks(&[
            // Another tool's output quoting a launch, as in this repo's own transcripts.
            call("x", "Bash", json!({"command":"grep Monitor"}), AT),
            result(
                "x",
                "Monitor started (task bquoted12, expires in 30m unless the source ends first)",
            ),
            // A launch that failed.
            call("m", "Monitor", json!({"command":"tail"}), AT),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"m","is_error":true,"content":"Monitor started (task berror123, expires in 30m)"}]}}),
            // A subagent's own launches.
            json!({"type":"assistant","isSidechain":true,"timestamp":AT,"message":{"content":[{"type":"tool_use","id":"s","name":"Workflow","input":{}}]}}),
            json!({"type":"user","isSidechain":true,"message":{"content":[{"type":"tool_result","tool_use_id":"s","content":"Workflow launched in background. Task ID: wside1234"}]}}),
        ]);
        assert!(!t.busy(0, 1100));
    }
    #[test]
    fn the_transcript_is_followed_as_it_grows() {
        let path = std::env::temp_dir().join(format!(
            "agentlight-tasks-test-{}.jsonl",
            std::process::id()
        ));
        let line = |v: Value| format!("{v}\n");
        fs::write(
            &path,
            line(call("w", "Workflow", json!({}), AT))
                + &line(result(
                    "w",
                    "Workflow launched in background. Task ID: wfollow12",
                )),
        )
        .unwrap();
        assert!(busy(&path, 0, 1100));
        // A line still being written isn't read yet.
        let end = line(
            json!({"type":"user","message":{"content":"<task-notification><task-id>wfollow12</task-id><status>completed</status></task-notification>"}}),
        );
        let (head, tail) = end.split_at(30);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        file.write_all(head.as_bytes()).unwrap();
        assert!(busy(&path, 0, 1100));
        file.write_all(tail.as_bytes()).unwrap();
        assert!(!busy(&path, 0, 1100));
        // A rewritten, shorter file is read again from the start.
        fs::write(
            &path,
            line(call("w", "Workflow", json!({}), AT))
                + &line(result(
                    "w",
                    "Workflow launched in background. Task ID: wagain123",
                )),
        )
        .unwrap();
        assert!(busy(&path, 0, 1100));
        fs::remove_file(&path).unwrap();
    }
}
