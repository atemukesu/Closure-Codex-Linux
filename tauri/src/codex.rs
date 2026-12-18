use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::mpsc,
    thread,
    time::Duration,
};

use serde_json::{json, Value};

use crate::{
    linked::{failure, now, Conversation, Host},
    platform,
    settings::read_json,
    workbuddy,
};

const OBSERVER: &str = include_str!("../../shared/companion/codex-renderer.js");
const THREAD_RETENTION_MS: u64 = 30 * 60_000;

#[derive(Default)]
pub struct Codex {
    connection: Option<(u16, String, workbuddy::Debugger)>,
    instance: String,
    sequence: u64,
    threads: HashMap<String, Thread>,
    local_quota: LocalQuota,
}

#[derive(Default)]
struct LocalQuota {
    generation: u64,
    pending: Option<mpsc::Receiver<Option<Value>>>,
    refresh_at: u64,
    value: Value,
}

impl LocalQuota {
    fn poll(&mut self, executable: &Path, home: &Path, generation: u64) -> &Value {
        if self.generation != generation {
            *self = Self {
                generation,
                ..Self::default()
            };
        }
        let at = now();
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return &self.value,
                result => {
                    self.pending = None;
                    self.value = result.ok().flatten().unwrap_or_default();
                    self.refresh_at = at + if self.value.is_null() { 15_000 } else { 60_000 };
                }
            }
        }
        if at >= self.refresh_at {
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let (exe, home) = (executable.to_owned(), home.to_owned());
            thread::spawn(move || {
                let _ = tx.send(read_local_quota(&exe, &home));
            });
        }
        &self.value
    }
}

// New Electron builds no longer accept mcp-request from the renderer.
// Use only the CLI shipped alongside the verified desktop executable.
fn read_local_quota(executable: &Path, home: &Path) -> Option<Value> {
    let cli = executable
        .parent()?
        .join("resources")
        .join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    let mut child = platform::command(&cli)
        .args(["app-server", "--listen", "stdio://"])
        .env("CODEX_HOME", home)
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let output = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = request_limits(&mut input, BufReader::new(output.take(1024 * 1024)));
        drop(input);
        let _ = tx.send(result);
    });
    let result = rx.recv_timeout(Duration::from_secs(10)).ok().flatten();
    for _ in 0..10 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return result;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn request_limits(input: &mut impl Write, output: impl BufRead) -> Option<Value> {
    let init = json!({"id":1,"method":"initialize","params":{"clientInfo":{
        "name":"closure_companion","version":env!("CARGO_PKG_VERSION")
    }}});
    writeln!(input, "{init}").ok()?;
    let mut initialized = false;
    for line in output.lines() {
        let message: Value = serde_json::from_str(&line.ok()?).ok()?;
        if !initialized && message["id"] == 1 {
            message["result"].as_object()?;
            initialized = true;
            writeln!(input, "{}", json!({"method":"initialized"})).ok()?;
            writeln!(
                input,
                "{}",
                json!({"id":2,"method":"account/rateLimits/read",
                "params":{"excludeResetCreditDetails":true}})
            )
            .ok()?;
        } else if initialized && message["id"] == 2 {
            let result = &message["result"];
            let limits = result
                .pointer("/rateLimitsByLimitId/codex")
                .unwrap_or(&result["rateLimits"]);
            if !limits.is_object() || limits["limitId"].as_str().is_some_and(|id| id != "codex") {
                return None;
            }
            return Some(json!({"rateLimits":limits}));
        }
    }
    None
}

#[derive(Default)]
struct Thread {
    state: Conversation,
    turn: String,
    token_base: Option<u64>,
    hidden: bool,
    completed_tools: HashSet<String>,
    started_at: Option<u64>,
    last_action: Option<String>,
    action_count: u64,
    waiting: bool,
}

fn session(local: &Path) -> Option<(u16, String, PathBuf, PathBuf)> {
    let value: Value = read_json(&local.join("ClosureCodexTheme/session.json"), 64 * 1024).ok()?;
    if value["running"] != true {
        return None;
    }
    let executable = PathBuf::from(value["executable"].as_str()?);
    let port = u16::try_from(value["port"].as_u64()?)
        .ok()
        .filter(|port| *port >= 1024)?;
    let browser = workbuddy::socket_url(&value["browser"], port, "/devtools/browser/")?;
    if !platform::codex_window(&executable) || !platform::owns_listener(port, &executable) {
        return None;
    }
    let directory = value["codexHome"]
        .as_str()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
        .or_else(|| std::env::home_dir().map(|path| path.join(".codex")))?;
    Some((port, browser.into(), executable, directory))
}

fn renderer(port: u16, browser: &str, executable: &Path) -> Option<workbuddy::Debugger> {
    if workbuddy::api(port, "version")?["webSocketDebuggerUrl"].as_str()? != browser {
        return None;
    }
    let pages = workbuddy::api(port, "list")?;
    let mut fallback = None;
    for page in pages.as_array()? {
        let Some(url) = page["url"]
            .as_str()
            .and_then(|value| url::Url::parse(value).ok())
        else {
            continue;
        };
        if page["type"] != "page"
            || url.scheme() != "app"
            || url.host_str() != Some("-")
            || url.path() != "/index.html"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            continue;
        }
        let Some(socket) =
            workbuddy::socket_url(&page["webSocketDebuggerUrl"], port, "/devtools/page/")
        else {
            continue;
        };
        let Some(mut debugger) = workbuddy::Debugger::connect(port, &socket, executable) else {
            continue;
        };
        if debugger.evaluate(OBSERVER) != Some(Value::Bool(true)) {
            continue;
        }
        if debugger.evaluate("document.hasFocus()") == Some(Value::Bool(true)) {
            return Some(debugger);
        }
        if fallback.is_none() {
            fallback = Some(debugger);
        }
    }
    fallback
}

impl Codex {
    #[cfg(all(test, target_os = "linux"))]
    pub fn using_renderer(&self) -> bool {
        self.connection.is_some()
    }

    pub fn stop(&mut self) {
        if let Some((_, _, mut debugger)) = self.connection.take() {
            let _ = debugger.evaluate("window.__closureCodexObserver?.dispose()");
        }
        *self = Self::default();
    }

    pub fn tick(&mut self, local: &Path) -> Host {
        let Some((snapshot, home)) = self.read(local) else {
            self.connection = None;
            #[cfg(target_os = "linux")]
            if let Some((pid, exe, home)) = platform::desktop_instance() {
                let instance = format!("desktop-{pid}");
                if self.instance != instance {
                    self.stop();
                    self.instance = instance.clone();
                }
                let Ok(events) = crate::desktop::events(&home) else {
                    return Host {
                        instance,
                        account: json!({"taskFeedUnavailable":true}),
                        ..Host::default()
                    };
                };
                let at = now();
                for event in events {
                    self.apply(&event, at);
                }
                let mut snapshot = json!({"instance":instance});
                if official_chat(&home) {
                    snapshot["quota"] = self.local_quota.poll(&exe, &home, pid.into()).clone();
                }
                return self.with_progress(&snapshot, at, &home);
            }
            return Host::default();
        };
        self.with_progress(&snapshot, now(), &home)
    }

    fn with_progress(&mut self, snapshot: &Value, at: u64, _home: &Path) -> Host {
        let host = self.update(snapshot, at);
        #[cfg(target_os = "linux")]
        let mut host = host;
        #[cfg(target_os = "linux")]
        if let Some(current) = host
            .conversations
            .iter_mut()
            .flatten()
            .filter(|v| v["work"]["active"] == true)
            .max_by_key(|v| v["lastActivityAt"].as_u64())
        {
            if let Some(id) = current["id"].as_str() {
                let turn = &self.threads[id].turn;
                if let Ok(progress) = crate::desktop::progress(_home, id, turn) {
                    current["work"]["codex"]["progress"] = progress;
                }
            }
        }
        host
    }

    fn update(&mut self, snapshot: &Value, at: u64) -> Host {
        let Some(instance) = snapshot["instance"].as_str() else {
            return Host::default();
        };
        if self.instance != instance {
            self.threads.clear();
            self.sequence = 0;
            self.instance = instance.into();
        }
        if let Some(events) = snapshot["events"].as_array() {
            for event in events {
                if let Some(sequence) = event["sequence"]
                    .as_u64()
                    .filter(|seq| *seq > self.sequence)
                {
                    self.sequence = sequence;
                    self.apply(event, at);
                }
            }
        }
        self.threads.retain(|_, thread| {
            thread.state.active || at.saturating_sub(thread.state.at) < THREAD_RETENTION_MS
        });
        Host {
            instance: self.instance.clone(),
            connected: true,
            conversations: Some(
                self.threads
                    .iter()
                    .filter(|(_, thread)| !thread.hidden)
                    .map(|(id, thread)| {
                        let mut value = thread.state.snapshot(id, at);
                        if value["work"]["active"] == true {
                            value["work"]["codex"] = json!({
                                "startedAt":thread.started_at,"action":thread.last_action,
                                "count":thread.action_count,"waiting":thread.waiting,
                            });
                        }
                        value
                    })
                    .collect(),
            ),
            account: parse_official_limits(&snapshot["quota"]),
        }
    }

    fn read(&mut self, local: &Path) -> Option<(Value, PathBuf)> {
        let (port, browser, executable, directory) = session(local)?;
        if self
            .connection
            .as_ref()
            .is_none_or(|(old, endpoint, _)| *old != port || endpoint != &browser)
        {
            self.stop();
            let debugger = renderer(port, &browser, &executable)?;
            self.connection = Some((port, browser, debugger));
        }
        let (_, _, debugger) = self.connection.as_mut()?;
        let official = official_chat(&directory);
        // Keep the cursor in the same renderer generation, including after navigations.
        let instance = serde_json::to_string(&self.instance).ok()?;
        let script = format!(
            "window.__closureCodexObserver?.snapshot({instance}, {}, {official}) ?? false",
            self.sequence
        );
        let mut snapshot = debugger.evaluate(&script)?;
        if snapshot == false && debugger.evaluate(OBSERVER)? == true {
            snapshot = debugger.evaluate(&script)?;
        }
        if !official || snapshot["needsLocalQuota"] != true || snapshot["instance"] != self.instance
        {
            self.local_quota = LocalQuota::default();
        }
        if official && snapshot["needsLocalQuota"] == true {
            let generation = snapshot["accountGeneration"].as_u64()?;
            let quota = self.local_quota.poll(&executable, &directory, generation);
            if !quota.is_null() {
                snapshot["quota"] = quota.clone();
            }
        }
        snapshot.is_object().then_some((snapshot, directory))
    }

    fn apply(&mut self, event: &Value, timestamp: u64) {
        let Some(id) = event["thread"].as_str().filter(|id| valid_id(id)) else {
            return;
        };
        let Some(kind) = event["kind"].as_str() else {
            return;
        };
        if kind == "thread" && event["active"] != true && event["hidden"] != true {
            return;
        }
        if !self.threads.contains_key(id) && self.threads.len() >= 250 {
            let Some(older) = self
                .threads
                .iter()
                .filter(|(_, thread)| {
                    !thread.state.active
                        || timestamp.saturating_sub(thread.state.at) >= THREAD_RETENTION_MS
                })
                .min_by_key(|(_, thread)| (thread.state.active, thread.state.at))
                .map(|(id, _)| id.clone())
            else {
                return;
            };
            self.threads.remove(&older);
        }
        let thread = self.threads.entry(id.into()).or_default();
        let at = event["at"].as_u64().unwrap_or(timestamp).min(timestamp);
        thread.state.at = thread.state.at.max(at);
        if kind == "thread" {
            thread.hidden |= event["hidden"] == true;
            if thread.hidden {
                thread.state.active = false;
            } else if event["active"] == true && thread.turn.is_empty() && !thread.state.active {
                thread.state.begin(false);
            }
            return;
        }
        if thread.hidden {
            return;
        }
        thread.apply(kind, event, at);
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

impl Thread {
    fn apply(&mut self, kind: &str, event: &Value, at: u64) {
        let turn = event["turn"].as_str().filter(|turn| valid_id(turn));
        if kind == "start" {
            if let Some(turn) = turn.filter(|turn| *turn != self.turn) {
                self.turn = turn.into();
                self.token_base = self.state.total;
                self.completed_tools.clear();
                self.started_at = Some(at);
                self.last_action = None;
                self.action_count = 0;
                self.waiting = false;
                self.state.begin(true);
            }
            return;
        }
        if let Some(turn) = turn {
            if self.turn.is_empty() && (self.state.active || kind == "usage") {
                self.turn = turn.into();
            }
            if self.turn != turn {
                return;
            }
        }
        match kind {
            "usage" => {
                let Some(total) = event["total"].as_u64() else {
                    return;
                };
                if self.token_base.is_none_or(|base| base > total) {
                    self.token_base = event["last"]
                        .as_u64()
                        .and_then(|last| total.checked_sub(last));
                }
                self.state.total = Some(total);
                self.state.turn_tokens = self.token_base.and_then(|base| total.checked_sub(base));
            }
            "output" if self.state.active => {
                self.state.talk_until = at + 2200;
            }
            "progress" if self.state.active => {
                self.state.talk_until = 0;
            }
            "tool" if self.state.active => self.tool(event),
            "activity" if self.state.active => {
                self.last_action = event["action"].as_str().map(str::to_owned);
                self.action_count = event["count"].as_u64().unwrap_or_default();
            }
            "question" | "answer" => {
                self.waiting = kind == "question";
                self.state.input(kind);
            }
            "end" if self.state.active => {
                let (status, reason) = match event["status"].as_str() {
                    Some("completed") => ("completed", ""),
                    Some("failed") => {
                        let reason = failure(event, "任务执行失败，请查看软件内提示。");
                        self.state.failed(reason);
                        ("error", reason)
                    }
                    _ => ("interrupted", "本轮被中断"),
                };
                self.state.end(status, reason, true);
            }
            _ => {}
        }
    }

    fn tool(&mut self, event: &Value) {
        let status = event["status"].as_str();
        if matches!(
            status,
            Some("declined" | "canceled" | "cancelled" | "interrupted")
        ) {
            return;
        }
        if let Some(id) = event["item"].as_str().filter(|id| valid_id(id)) {
            if self.completed_tools.len() >= 512 {
                self.completed_tools.clear();
            }
            if !self.completed_tools.insert(id.into()) {
                return;
            }
        }
        self.state.talk_until = 0;
        if !matches!(
            event["tool"].as_str(),
            Some("commandExecution" | "fileChange" | "mcpToolCall")
        ) {
            return;
        }
        self.last_action = event["tool"].as_str().map(str::to_owned);
        self.action_count += 1;
        let failed = status == Some("failed")
            || event["exitCode"].as_i64().is_some_and(|code| code != 0)
            || event["failed"] == true;
        if failed || status == Some("completed") {
            self.state.tool(failed);
        }
    }
}

fn official_chat(directory: &Path) -> bool {
    #[derive(Default, serde::Deserialize)]
    struct AccountConfig {
        chatgpt_base_url: Option<String>,
    }

    let mut text = String::new();
    let read = File::open(directory.join("config.toml"))
        .and_then(|file| file.take(1024 * 1024 + 1).read_to_string(&mut text));
    let config: AccountConfig = match read {
        Ok(size) if size <= 1024 * 1024 => match toml::from_str(&text) {
            Ok(config) => config,
            Err(_) => return false,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => AccountConfig::default(),
        _ => return false,
    };
    let base = config
        .chatgpt_base_url
        .or_else(|| std::env::var("CHATGPT_BASE_URL").ok());
    #[cfg(windows)]
    let base = base.or_else(|| {
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey("Environment")
            .ok()?
            .get_value("CHATGPT_BASE_URL")
            .ok()
    });
    base.is_none_or(|base| {
        url::Url::parse(&base).is_ok_and(|url| {
            url.origin().ascii_serialization() == "https://chatgpt.com"
                && url.username().is_empty()
                && url.password().is_none()
        })
    })
}

fn collect_limits(
    limits: &Value,
    percent: &str,
    duration: &str,
    resets: &str,
    timestamp: u64,
) -> Vec<Value> {
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            let item = &limits[key];
            let used = item[percent].as_f64()?;
            let minutes = item[duration].as_u64()?;
            let reset = item[resets].as_u64()?.checked_mul(1000)?;
            ((0.0..=100.0).contains(&used) && minutes > 0 && reset > timestamp)
                .then(|| json!({"minutes":minutes,"remaining":100.0-used,"resetsAt":reset}))
        })
        .collect()
}

fn parse_official_limits(result: &Value) -> Value {
    let limits = result
        .pointer("/rateLimitsByLimitId/codex")
        .unwrap_or(&result["rateLimits"]);
    let quantity = limits["credits"]["balance"].as_str().filter(|balance| {
        balance.len() <= 25
            && balance.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && balance.parse::<f64>().is_ok_and(f64::is_finite)
    });
    let credits = if limits["credits"]["unlimited"] == true {
        Some(json!({"unlimited":true}))
    } else {
        quantity.map(|balance| json!({"balance":balance}))
    };
    let quota = collect_limits(
        limits,
        "usedPercent",
        "windowDurationMins",
        "resetsAt",
        now(),
    );
    json!({"source":"official","quota":quota,"credits":credits})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_turn_keeps_its_terminal_feedback_and_then_expires() {
        let mut codex = Codex::default();
        let snapshot = |events: Value| json!({"instance":"renderer","events":events});
        let start = json!({"thread":"chat","turn":"long","kind":"start","sequence":1});
        let end =
            json!({"thread":"chat","turn":"long","kind":"end","status":"failed","sequence":2});
        let later = 31 * 60_000;

        let child =
            json!({"thread":"child","kind":"thread","hidden":true,"active":true,"sequence":2});
        codex.update(&snapshot(json!([start, child])), 0);
        let quiet = codex.update(&snapshot(json!([])), later);
        assert!(!codex.threads.contains_key("child"));
        assert_eq!(quiet.conversations.unwrap()[0]["work"]["active"], false);
        for sequence in [3, 4] {
            let mut event = end.clone();
            event["sequence"] = json!(sequence);
            let host = codex.update(&snapshot(json!([event])), later);
            let rows = host.conversations.unwrap();
            assert_eq!(rows[0]["turnEnd"]["seq"], 1);
            assert_eq!(rows[0]["turnEnd"]["kind"], "error");
            assert_eq!(rows[0]["errors"]["count"], 1);
        }
        let expired = codex.update(&snapshot(json!([])), later + THREAD_RETENTION_MS);
        assert!(expired.conversations.unwrap().is_empty());
    }

    #[test]
    fn tracks_tool_results_separately_from_turn_failures() {
        let mut codex = Codex::default();
        let mut record = |kind: &str, fields: Value| {
            let mut event = json!({
                "thread":"thread-1","turn":"turn-1","kind":kind,"at":1000
            });
            event
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            codex.apply(&event, 1000);
            let thread = &codex.threads["thread-1"];
            thread.state.snapshot("thread-1", 1000)
        };
        let start = record("start", json!({}));
        assert_eq!(start["turnStartSeq"], 1);
        assert_eq!(record("start", json!({}))["turnStartSeq"], 1);
        let tool = json!({"tool":"commandExecution","item":"cmd-1","status":"failed","exitCode":1});
        let failed = record("tool", tool.clone());
        assert_eq!(failed["tools"], json!({"ok":0,"fail":1}));
        assert_eq!(failed["errors"]["count"], 0);
        assert_eq!(record("tool", tool)["tools"]["fail"], 1);
        record("progress", json!({}));
        assert_eq!(
            record("usage", json!({"total":123,"last":23}))["closureCompanion"]["tokenUsage"],
            json!({"total":123,"turn":23})
        );
        let done = record("end", json!({"status":"completed"}));
        assert_eq!(done["turnEnd"]["kind"], "completed");
        assert_eq!(done["turnEnd"]["seq"], 1);
        assert_eq!(
            record("end", json!({"status":"completed"}))["turnEnd"]["seq"],
            1
        );
        record("start", json!({"turn":"turn-2"}));
        let failed_turn = record(
            "end",
            json!({"turn":"turn-2","status":"failed","error":{"statusCode":429}}),
        );
        assert_eq!(failed_turn["turnEnd"]["kind"], "error");
        assert_eq!(failed_turn["errors"]["count"], 1);
    }
    #[test]
    fn error_summaries_prefer_explicit_error_fields() {
        assert_eq!(
            failure(
                &json!({"codex_error_info":{"httpConnectionFailed":{"http_status_code":429}},
            "message":"connection timed out"}),
                "fallback"
            ),
            "请求频率或额度受限"
        );
        assert_eq!(
            failure(
                &json!({"error":{"codexErrorInfo":"contextWindowExceeded"}}),
                "fallback"
            ),
            "超出模型上下文长度"
        );
        assert_eq!(
            failure(
                &json!({"message":"processed 429 files","arguments":"timeout","output":"HTTP 403"}),
                "fallback"
            ),
            "fallback"
        );
    }
}
