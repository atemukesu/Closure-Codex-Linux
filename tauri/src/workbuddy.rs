use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tungstenite::{client, Message, WebSocket};
use url::Url;

use crate::{
    linked::{failure, now, Conversation, Host},
    platform,
    settings::read_json,
};

const OBSERVER: &str = include_str!("../../shared/companion/workbuddy-renderer.js");
const TIMEOUT: Duration = Duration::from_secs(3);

pub fn runtime_executable(launcher: &Path) -> Option<PathBuf> {
    let install = launcher.parent()?;
    if install.join("resources/app.asar").is_file() {
        return Some(launcher.to_path_buf());
    }
    let mut activation = String::new();
    File::open(install.join("activation.record"))
        .ok()?
        .take(4096)
        .read_to_string(&mut activation)
        .ok()?;
    let mut lines = activation.lines();
    if lines.next()? != "WB-ACTIVATION-1" {
        return None;
    }
    let version = lines.nth(2)?;
    if version.split('.').count() != 3
        || !version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let runtime = install.join("versions").join(version);
    let executable = runtime.join("WorkBuddy-app.exe");
    (executable.is_file() && runtime.join("resources/app.asar").is_file()).then_some(executable)
}

pub(crate) fn api(port: u16, path: &str) -> Option<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    agent
        .get(format!("http://127.0.0.1:{port}/json/{path}"))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json()
        .ok()
}

pub(crate) fn socket_url(value: &Value, port: u16, prefix: &str) -> Option<Url> {
    let url = Url::parse(value.as_str()?).ok()?;
    let id = url.path().strip_prefix(prefix)?;
    (url.scheme() == "ws"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    .then_some(url)
}

fn recorded_port(local: &Path, launcher: &Path, runtime: &Path) -> Option<u16> {
    let file = local.join("ClosureWorkBuddyTheme/session.json");
    let record: Value = read_json(&file, 64 * 1024).ok()?;
    let path = Path::new(record["executable"].as_str()?);
    let port = u16::try_from(record["port"].as_u64()?).ok()?;
    (port >= 1024
        && (platform::same_path(path, runtime) || platform::same_path(path, launcher))
        && platform::owns_listener(port, runtime))
    .then_some(port)
}

fn discover(local: &Path, launcher: &Path, executable: &Path) -> Option<(u16, Url)> {
    let renderer = executable
        .parent()?
        .join("resources/app.asar/renderer/index.html");
    let port = recorded_port(local, launcher, executable)?;
    let list = api(port, "list")?;
    let target = list.as_array()?.iter().find_map(|target| {
        let page = Url::parse(target["url"].as_str()?).ok()?;
        (target["type"] == "page"
            && !page.query_pairs().any(|(k, _)| k == "windowAppId")
            && page
                .to_file_path()
                .is_ok_and(|path| platform::same_path(&path, &renderer)))
        .then(|| socket_url(&target["webSocketDebuggerUrl"], port, "/devtools/page/"))
        .flatten()
    })?;
    Some((port, target))
}

pub(crate) struct Debugger {
    socket: WebSocket<TcpStream>,
    id: u32,
    port: u16,
}

impl Debugger {
    pub(crate) fn connect(port: u16, url: &Url, executable: &Path) -> Option<Self> {
        if !platform::owns_listener(port, executable) {
            return None;
        }
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&addr, TIMEOUT).ok()?;
        stream.set_read_timeout(Some(TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(TIMEOUT)).ok()?;
        let (socket, _) = client(url.as_str(), stream).ok()?;
        Some(Self {
            socket,
            id: 0,
            port,
        })
    }

    pub(crate) fn evaluate(&mut self, expression: &str) -> Option<Value> {
        self.id += 1;
        let msg = json!({"id":self.id,"method":"Runtime.evaluate",
            "params":{"expression":expression,"returnByValue":true,"awaitPromise":true}});
        self.socket
            .send(Message::Text(msg.to_string().into()))
            .ok()?;
        let until = Instant::now() + TIMEOUT;
        while Instant::now() < until {
            let message = self.socket.read().ok()?;
            if let Message::Text(text) = message {
                if text.len() > 2 * 1024 * 1024 {
                    return None;
                }
                let Ok(message) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if message["id"] == self.id {
                    return message.pointer("/result/result/value").cloned();
                }
            }
        }
        None
    }
}

#[derive(Default)]
pub struct WorkBuddy {
    debugger: Option<Debugger>,
    sessions: HashMap<String, Conversation>,
    instance: String,
    sequence: u64,
}

impl WorkBuddy {
    pub fn stop(&mut self, executable: &Path) {
        if let Some(mut debugger) = self.debugger.take() {
            if runtime_executable(executable)
                .is_some_and(|runtime| platform::owns_listener(debugger.port, &runtime))
            {
                debugger.evaluate("window.__closureCompanionBridge?.dispose()");
            }
        }
        *self = Self::default();
    }

    pub fn tick(&mut self, local: &Path, executable: &Path) -> Host {
        self.read(local, executable).unwrap_or_else(|| {
            self.debugger = None;
            Host::default()
        })
    }

    fn read(&mut self, local: &Path, launcher: &Path) -> Option<Host> {
        let runtime = runtime_executable(launcher)?;
        let executable = runtime.as_path();
        if self.debugger.is_none() {
            let (port, url) = discover(local, launcher, executable)?;
            self.debugger = Debugger::connect(port, &url, executable);
            self.instance.clear();
        }
        let debugger = self.debugger.as_mut()?;
        if !platform::owns_listener(debugger.port, executable)
            || debugger.evaluate(OBSERVER)? != true
        {
            return None;
        }
        let snapshot = debugger.evaluate("window.__closureCompanionBridge.snapshot()")?;
        self.update(&snapshot, now())
    }

    fn update(&mut self, snapshot: &Value, timestamp: u64) -> Option<Host> {
        let instance = snapshot["instance"].as_str()?;
        let sequence = snapshot["sequence"].as_u64()?;
        let rows = snapshot["sessions"].as_array()?;
        if self.instance != instance || sequence < self.sequence {
            self.instance = instance.into();
            self.sessions.clear();
        } else {
            let visible: HashSet<_> = rows.iter().filter_map(|row| row["id"].as_str()).collect();
            self.sessions.retain(|id, _| visible.contains(id.as_str()));
            for event in snapshot["events"].as_array()? {
                if event["seq"].as_u64().unwrap_or(0) <= self.sequence {
                    continue;
                }
                let Some(id) = event["id"].as_str().filter(|id| visible.contains(id)) else {
                    continue;
                };
                if self.sessions.len() >= 250 && !self.sessions.contains_key(id) {
                    if let Some(key) = self
                        .sessions
                        .iter()
                        .filter(|(_, value)| !value.active)
                        .min_by_key(|(_, value)| value.at)
                        .map(|(key, _)| key.clone())
                    {
                        self.sessions.remove(&key);
                    } else {
                        continue;
                    }
                }
                let state = self.sessions.entry(id.into()).or_default();
                state.at = state
                    .at
                    .max(event["at"].as_u64().unwrap_or(timestamp).min(timestamp));
                let data = &event["data"];
                match event["kind"].as_str() {
                    Some("start") if !state.active => {
                        state.begin(true);
                        state.turn_tokens = Some(0);
                    }
                    Some("end") => {
                        let terminal = match data["kind"].as_str() {
                            Some("completed") => "completed",
                            Some("error") => "error",
                            _ => "interrupted",
                        };
                        let reason = if terminal == "error" {
                            let reason =
                                failure(&data["error"], "任务执行失败，请查看软件内提示。");
                            state.failed(reason);
                            reason
                        } else {
                            ""
                        };
                        state.end(terminal, reason, true);
                    }
                    Some("mode") => {
                        state.active = true;
                        state.talk_until = if data["mode"] == "outputting" {
                            timestamp + 1800
                        } else {
                            0
                        };
                    }
                    Some("tool") => state.tool(data["failed"] == true),
                    Some("question") => state.input("question"),
                    Some("answer") => state.input("answer"),
                    Some("usage") => {
                        if let Some(total) = data["total"].as_u64() {
                            state.total = Some(state.total.unwrap_or(0).saturating_add(total));
                            state.turn_tokens =
                                Some(state.turn_tokens.unwrap_or(0).saturating_add(total));
                        }
                    }
                    _ => {}
                }
            }
        }
        for row in rows {
            if self.sessions.len() >= 250 {
                break;
            }
            if let Some(id) = row["id"].as_str() {
                self.sessions.entry(id.into()).or_insert_with(|| {
                    let mut state = Conversation::default();
                    state.active = matches!(
                        row["state"].as_str(),
                        Some("planning" | "working" | "pending")
                    );
                    state.at = row["lastActivityAt"].as_u64().unwrap_or(0).min(timestamp);
                    state
                });
            }
        }
        self.sequence = sequence;
        Some(Host {
            instance: self.instance.clone(),
            connected: true,
            account: credits(&snapshot["billing"]),
            conversations: Some(
                self.sessions
                    .iter()
                    .map(|(id, state)| state.snapshot(id, timestamp))
                    .collect(),
            ),
        })
    }
}

fn credits(value: &Value) -> Value {
    let (status, credits) = match value["status"].as_str() {
        Some("checking") => ("checking", Value::Null),
        Some("signed-out") => ("signed-out", Value::Null),
        Some("ready") if value["unlimited"] == true => ("ready", json!({"unlimited":true})),
        Some("ready") => match value["balance"].as_str().filter(|balance| {
            balance.len() < 64 && balance.parse::<f64>().is_ok_and(f64::is_finite)
        }) {
            Some(balance) => ("ready", json!({"balance":balance})),
            None => ("unavailable", Value::Null),
        },
        _ => ("unavailable", Value::Null),
    };
    json!({"source":"official","quota":[],"accountStatus":status,"credits":credits})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::{Installs, Product};
    use crate::launch::Agent;

    #[test]
    fn current_membership_removes_hidden_sessions_even_with_buffered_events() {
        let mut buddy = WorkBuddy::default();
        let base = json!({"instance":"fixture","sequence":0,"sessions":[{"id":"old","state":"working"}],"events":[]});
        assert_eq!(
            buddy.update(&base, 10).unwrap().conversations.unwrap()[0]["id"],
            "old"
        );
        let next = json!({"instance":"fixture","sequence":2,
            "sessions":[{"id":"main","state":"working"},{"id":"quiet","state":"pending"}],
            "events":[{"seq":1,"id":"old","kind":"start"},{"seq":2,"id":"main","kind":"start"}]});
        let rows = buddy.update(&next, 20).unwrap().conversations.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row["id"] != "old"));
        let main = rows.iter().find(|row| row["id"] == "main").unwrap();
        assert_eq!(main["turnStartSeq"], 1);
        let quiet = rows.iter().find(|row| row["id"] == "quiet").unwrap();
        assert_eq!(quiet["turnStartSeq"], 0);
        assert_eq!(quiet["work"]["active"], true);
    }

    #[test]
    #[ignore = "requires the locally installed WorkBuddy desktop app"]
    fn menu_launch_applies_the_theme_setting_and_connects_workbuddy() {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let installs = Installs::new(&local);
        let launcher = installs.get(Product::WorkBuddy).unwrap();
        let runtime = runtime_executable(&launcher).unwrap();
        let mut adapter = WorkBuddy::default();

        for theme_enabled in [true, false, true] {
            Agent::WorkBuddy.open(&installs, theme_enabled, 0).unwrap();
            let (port, url) = discover(&local, &launcher, &runtime).unwrap();
            let mut debugger = Debugger::connect(port, &url, &runtime).unwrap();
            assert_eq!(
                debugger.evaluate("document.documentElement.getAttribute('data-closure-workbuddy-theme') === 'on'"),
                Some(json!(theme_enabled))
            );
            let deadline = Instant::now() + Duration::from_secs(25);
            loop {
                let host = adapter.tick(&local, &launcher);
                if host.connected
                    && matches!(
                        host.account["accountStatus"].as_str(),
                        Some("ready" | "signed-out")
                    )
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "WorkBuddy account service did not finish"
                );
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
}
