//! Read-only task feed for the OpenCode desktop/CLI SQLite database.
//!
//! Only normalized activity, safe labels and token counts leave this module.
//! Raw commands, patches, tool output, reasoning and service credentials are
//! never read into the frontend payload.

use std::{
    collections::{hash_map::DefaultHasher, HashMap, HashSet},
    env, fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};

use crate::linked::{failure, now, Conversation, Host};

const SESSION_LIMIT: i64 = 64;
const ACTIVE_LIMIT: i64 = 16;

#[derive(Default)]
pub struct Opencode {
    instance: String,
    sessions: HashMap<String, Session>,
}

struct Session {
    conv: Conversation,
    turn: TurnState,
    updated: i64,
    active_flag: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            conv: Conversation::default(),
            turn: TurnState::default(),
            updated: 0,
            active_flag: false,
        }
    }
}

struct TurnState {
    user_seq: i64,
    started_at: u64,
    ended: bool,
    waiting: bool,
    last_action: Option<String>,
    action_count: u64,
    tools: HashMap<(String, i64), u8>,
    last_detail: Option<Value>,
    progress: Value,
}

impl Default for TurnState {
    fn default() -> Self {
        Self {
            user_seq: -1,
            started_at: 0,
            ended: false,
            waiting: false,
            last_action: None,
            action_count: 0,
            tools: HashMap::new(),
            last_detail: None,
            progress: Value::Null,
        }
    }
}

impl TurnState {
    fn new(user_seq: i64, started_at: u64) -> Self {
        Self {
            user_seq,
            started_at,
            ..Self::default()
        }
    }
}

struct SessionRow {
    id: String,
    created: i64,
    updated: i64,
    active: bool,
    tokens: u64,
    idle_outcome: Option<String>,
}

fn unavailable(instance: String) -> Host {
    Host {
        instance,
        connected: false,
        conversations: None,
        account: json!({"taskFeedUnavailable":true}),
    }
}

fn default_db(local: &Path) -> Option<PathBuf> {
    if let Some(value) = env::var_os("OPENCODE_DB").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(value);
        let path = if path.is_absolute() {
            path
        } else {
            env::current_dir().ok()?.join(path)
        };
        return path.is_file().then_some(path);
    }
    let directory = local.join("opencode");
    let entries = fs::read_dir(&directory).ok()?;
    let mut best: Option<(SystemTime, bool, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_default = name == "opencode.db";
        let is_channel = name
            .strip_prefix("opencode-")
            .and_then(|rest| rest.strip_suffix(".db"))
            .is_some_and(|channel| {
                !channel.is_empty()
                    && channel
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            });
        if !is_default && !is_channel {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let mut modified = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .unwrap_or(UNIX_EPOCH);
        if let Ok(wal) = fs::metadata(format!("{}-wal", path.display())) {
            if let Ok(time) = wal.modified() {
                modified = modified.max(time);
            }
        }
        if best
            .as_ref()
            .is_none_or(|(at, preferred, _)| (modified, is_default) > (*at, *preferred))
        {
            best = Some((modified, is_default, path));
        }
    }
    best.map(|(_, _, path)| path)
}

fn instance_for(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    if let Ok(meta) = fs::metadata(&path) {
        meta.dev().hash(&mut hasher);
        meta.ino().hash(&mut hasher);
    }
    format!("sqlite-{:016x}", hasher.finish())
}

const SESSION_COLUMNS: &str = "id, time_created, time_updated,
    COALESCE(time_busy > COALESCE(time_idle, -1), 0),
    COALESCE(tokens_input, 0) + COALESCE(tokens_output, 0)
      + COALESCE(tokens_reasoning, 0) + COALESCE(tokens_cache_read, 0)
      + COALESCE(tokens_cache_write, 0),
    idle_outcome";

fn query_sessions(db: &Connection, active_only: bool) -> rusqlite::Result<Vec<SessionRow>> {
    let condition = if active_only {
        " AND COALESCE(time_busy > COALESCE(time_idle, -1), 0) = 1"
    } else {
        ""
    };
    let limit = if active_only {
        ACTIVE_LIMIT
    } else {
        SESSION_LIMIT
    };
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM session_v2
         WHERE parent_id IS NULL AND time_archived IS NULL{condition}
         ORDER BY time_updated DESC LIMIT {limit}"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([], |row| {
        Ok(SessionRow {
            id: row.get(0)?,
            created: row.get(1)?,
            updated: row.get(2)?,
            active: row.get::<_, i64>(3)? != 0,
            tokens: row.get::<_, i64>(4)?.max(0) as u64,
            idle_outcome: row.get(5)?,
        })
    })?;
    rows.collect()
}

fn query_user(db: &Connection, id: &str) -> rusqlite::Result<Option<(i64, i64)>> {
    db.query_row(
        "SELECT seq, time_created FROM session_message
         WHERE session_id=?1 AND type='user' ORDER BY seq DESC LIMIT 1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

fn query_idle(
    db: &Connection,
    id: &str,
    user_seq: i64,
) -> rusqlite::Result<Option<(i64, String, String, String)>> {
    db.query_row(
        "SELECT seq,
            COALESCE(CAST(json_extract(data, '$.outcome') AS TEXT), ''),
            COALESCE(CAST(json_extract(data, '$.error.type') AS TEXT), ''),
            COALESCE(substr(CAST(json_extract(data, '$.error.message') AS TEXT), 1, 2048), '')
         FROM session_message
         WHERE session_id=?1 AND type='idle' AND seq>?2 AND json_valid(data)
         ORDER BY seq DESC LIMIT 1",
        rusqlite::params![id, user_seq],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .optional()
}

fn query_turn_tokens(db: &Connection, id: &str, user_seq: i64) -> rusqlite::Result<u64> {
    let total: i64 = db.query_row(
        "SELECT COALESCE(SUM(
            COALESCE(json_extract(data, '$.tokens.input'), 0)
          + COALESCE(json_extract(data, '$.tokens.output'), 0)
          + COALESCE(json_extract(data, '$.tokens.reasoning'), 0)
          + COALESCE(json_extract(data, '$.tokens.cache.read'), 0)
          + COALESCE(json_extract(data, '$.tokens.cache.write'), 0)
        ), 0)
        FROM session_message WHERE session_id=?1 AND type='assistant' AND seq>?2 AND json_valid(data)",
        rusqlite::params![id, user_seq],
        |row| row.get(0),
    )?;
    Ok(total.max(0) as u64)
}

fn tool_kind(name: &str) -> &'static str {
    match name {
        "shell" => "commandExecution",
        "edit" | "write" | "apply_patch" => "fileChange",
        "read" => "fileRead",
        "websearch" | "webfetch" => "webSearch",
        _ => "mcpToolCall",
    }
}

fn tool_label(
    name: &str,
    command: &str,
    path: &str,
    query: &str,
    url: &str,
    patch: &str,
    pattern: &str,
) -> Option<String> {
    match name {
        "shell" => crate::desktop::command_label(command),
        "edit" | "write" | "read" => crate::desktop::filename(path),
        "apply_patch" => patch.lines().find_map(|line| {
            line.strip_prefix("*** ")
                .and_then(|rest| rest.split_once(" File: "))
                .and_then(|(_, file)| crate::desktop::filename(file.trim()))
        }),
        "websearch" => crate::desktop::summary(query),
        "webfetch" => url::Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .and_then(|host| crate::desktop::summary(&host)),
        "glob" | "grep" => crate::desktop::summary(pattern),
        "execute" | "question" | "skill" => crate::desktop::summary(name),
        _ => crate::desktop::summary(name),
    }
}

fn scan_turn(
    db: &Connection,
    id: &str,
    turn: &mut TurnState,
    conv: &mut Conversation,
    timestamp: u64,
) -> rusqlite::Result<()> {
    let mut statement = db.prepare(
        "SELECT p.message_id, p.ordinal,
            COALESCE(CAST(json_extract(p.data, '$.name') AS TEXT), ''),
            COALESCE(CAST(json_extract(p.data, '$.state.status') AS TEXT), ''),
            COALESCE(substr(CAST(json_extract(p.data, '$.state.input.command') AS TEXT), 1, 4096), ''),
            COALESCE(CAST(json_extract(p.data, '$.state.input.path') AS TEXT), ''),
            COALESCE(substr(CAST(json_extract(p.data, '$.state.input.query') AS TEXT), 1, 1024), ''),
            COALESCE(substr(CAST(json_extract(p.data, '$.state.input.url') AS TEXT), 1, 1024), ''),
            COALESCE(substr(CAST(json_extract(p.data, '$.state.input.patch') AS TEXT), 1, 4096), ''),
            COALESCE(substr(CAST(json_extract(p.data, '$.state.input.pattern') AS TEXT), 1, 1024), ''),
            p.time_updated
         FROM session_part p
         JOIN session_message m ON m.id = p.message_id
         WHERE p.session_id=?1 AND p.type='tool' AND m.seq>?2 AND json_valid(p.data)
         ORDER BY m.seq, p.ordinal",
    )?;
    let mut rows = statement.query(rusqlite::params![id, turn.user_seq])?;
    let mut waiting = false;
    let mut any_running = false;
    let mut latest_detail = None;
    let mut max_time = 0i64;
    while let Some(row) = rows.next()? {
        let message_id: String = row.get(0)?;
        let ordinal: i64 = row.get(1)?;
        let name: String = row.get(2)?;
        let status: String = row.get(3)?;
        let command: String = row.get(4)?;
        let path: String = row.get(5)?;
        let query: String = row.get(6)?;
        let url: String = row.get(7)?;
        let patch: String = row.get(8)?;
        let pattern: String = row.get(9)?;
        let updated: i64 = row.get(10)?;
        let running = matches!(status.as_str(), "running" | "pending");
        let failed = status == "error";
        let completed = status == "completed" || failed;
        let code = if status == "completed" {
            1
        } else if failed {
            2
        } else {
            0
        };
        let previous = turn.tools.insert((message_id, ordinal), code);
        if completed && previous.unwrap_or(0) == 0 {
            turn.action_count = turn.action_count.saturating_add(1);
            let kind = tool_kind(&name);
            turn.last_action = Some(kind.to_owned());
            conv.tool(failed);
        }
        if name == "question" && running {
            waiting = true;
        }
        any_running |= running;
        let detail = json!({
            "kind":tool_kind(&name),
            "label":tool_label(&name, &command, &path, &query, &url, &patch, &pattern),
            "running":running,
            "failed":failed
        });
        latest_detail = Some(detail);
        max_time = max_time.max(updated);
    }
    drop(rows);
    drop(statement);
    if waiting != turn.waiting {
        conv.input(if waiting { "question" } else { "answer" });
        turn.waiting = waiting;
    }
    turn.last_detail = latest_detail;
    let note = db
        .query_row(
            "SELECT substr(CAST(json_extract(p.data, '$.text') AS TEXT), 1, 1024)
             FROM session_part p
             JOIN session_message m ON m.id = p.message_id
             WHERE p.session_id=?1 AND p.type='text' AND m.type='assistant' AND m.seq>?2
               AND json_valid(p.data) AND json_valid(m.data)
               AND COALESCE(CAST(json_extract(m.data, '$.finish') AS TEXT), '') IN ('', 'tool-calls')
             ORDER BY p.time_updated DESC, m.seq DESC, p.ordinal DESC LIMIT 1",
            rusqlite::params![id, turn.user_seq],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
        .and_then(|text| crate::desktop::summary(&text));
    turn.progress = if note.is_some() || turn.last_detail.is_some() {
        json!({"note":note,"detail":turn.last_detail})
    } else {
        Value::Null
    };

    let latest: Option<(String, String, i64)> = db
        .query_row(
            "SELECT type, COALESCE(CAST(json_extract(data, '$.finish') AS TEXT), ''), time_updated
             FROM session_message WHERE session_id=?1 AND json_valid(data)
             ORDER BY seq DESC LIMIT 1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((kind, finish, time)) = latest {
        max_time = max_time.max(time);
        conv.talk_until = if kind == "assistant" && finish.is_empty() && !any_running {
            timestamp.saturating_add(2200)
        } else {
            0
        };
    }
    if max_time > 0 {
        conv.at = conv.at.max(max_time as u64);
    }
    Ok(())
}

fn opencode_failure(error_type: &str, message: &str) -> &'static str {
    let kind = error_type.to_ascii_lowercase();
    if kind == "aborted" {
        return "本轮被中断";
    }
    if kind.contains("no-route") || kind.contains("model") || message.contains("Model unavailable")
    {
        return "找不到可用模型";
    }
    if kind.contains("transport") || kind.contains("connection") || kind.contains("network") {
        return "连接失败";
    }
    if kind.contains("auth") || kind.contains("unauthorized") {
        return "身份验证失败";
    }
    if (kind.contains("rate") || kind.contains("quota") || kind.contains("limit"))
        && !kind.contains("output-limit")
    {
        return "请求频率或额度受限";
    }
    if kind.contains("timeout") {
        return "请求超时";
    }
    if kind.contains("context") {
        return "超出模型上下文长度";
    }
    if kind.contains("invalid-request") || kind.contains("bad-request") {
        return "请求参数无效";
    }
    if kind.contains("output-limit") || kind.contains("length") {
        return "回复达到长度上限";
    }
    if kind.contains("invalid-output") {
        return "模型返回内容无效";
    }
    if kind.contains("internal") {
        return "服务端内部错误";
    }
    failure(
        &json!({"error":{"code":error_type,"message":message}}),
        "任务执行失败，请查看软件内提示。",
    )
}

fn finish_turn(session: &mut Session, outcome: &str, error_type: &str, error_message: &str) {
    let (kind, reason) = match outcome {
        "failed" if error_type.eq_ignore_ascii_case("aborted") => ("interrupted", "本轮被中断"),
        "failed" => {
            let reason = opencode_failure(error_type, error_message);
            session.conv.failed(reason);
            ("error", reason)
        }
        "interrupted" => ("interrupted", "本轮被中断"),
        _ => ("completed", ""),
    };
    session.conv.end(kind, reason, true);
    session.turn.ended = true;
    session.turn.waiting = false;
    session.conv.talk_until = 0;
}

impl Session {
    fn snapshot(&self, id: &str, timestamp: u64) -> Value {
        let mut value = self.conv.snapshot(id, timestamp);
        if value["work"]["active"] == true {
            let action = self.turn.last_action.as_deref().or_else(|| {
                self.turn
                    .last_detail
                    .as_ref()
                    .and_then(|detail| detail["kind"].as_str())
            });
            value["work"]["opencode"] = json!({
                "startedAt":self.turn.started_at,
                "action":action,
                "count":self.turn.action_count,
                "waiting":self.turn.waiting,
                "progress":self.turn.progress,
            });
        }
        value
    }
}

impl Opencode {
    pub fn tick(&mut self, local: &Path) -> Host {
        let Some(path) = default_db(local) else {
            self.sessions.clear();
            self.instance.clear();
            return Host::default();
        };
        let instance = instance_for(&path);
        if self.instance != instance {
            self.sessions.clear();
            self.instance = instance.clone();
        }
        let db = match Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) {
            Ok(db) => db,
            Err(_) => return unavailable(instance),
        };
        if db.busy_timeout(Duration::from_millis(50)).is_err() {
            return unavailable(instance);
        }
        match self.read(&db) {
            Ok(conversations) => Host {
                instance,
                connected: true,
                conversations: Some(conversations),
                account: json!({"source":"opencode","quota":[]}),
            },
            Err(_) => unavailable(instance),
        }
    }

    fn read(&mut self, db: &Connection) -> rusqlite::Result<Vec<Value>> {
        let mut rows = query_sessions(db, false)?;
        rows.extend(query_sessions(db, true)?);
        let timestamp = now();
        let mut seen = HashSet::new();
        let mut conversations = Vec::new();
        for row in rows {
            if !seen.insert(row.id.clone()) {
                continue;
            }
            conversations.push(self.update(db, row, timestamp)?);
        }
        self.sessions.retain(|id, _| seen.contains(id));
        Ok(conversations)
    }

    fn update(
        &mut self,
        db: &Connection,
        row: SessionRow,
        timestamp: u64,
    ) -> rusqlite::Result<Value> {
        let existed = self.sessions.contains_key(&row.id);
        let was_active = self
            .sessions
            .get(&row.id)
            .is_some_and(|session| session.active_flag);
        let changed = self
            .sessions
            .get(&row.id)
            .is_none_or(|session| session.updated != row.updated);
        let session = self.sessions.entry(row.id.clone()).or_default();
        let user = query_user(db, &row.id)?;
        let user_seq = user.map(|(seq, _)| seq).unwrap_or(0);
        let started_at = user
            .map(|(_, created)| created.max(0) as u64)
            .unwrap_or(row.created.max(0) as u64);

        if !existed && !row.active {
            session.turn.user_seq = user_seq;
            session.turn.started_at = started_at;
            session.turn.ended = true;
            if user_seq > 0 {
                session.conv.begin(false);
                if let Some((_, outcome, error_type, error_message)) =
                    query_idle(db, &row.id, user_seq)?
                {
                    finish_turn(session, &outcome, &error_type, &error_message);
                } else if let Some(outcome) = row.idle_outcome.as_deref() {
                    finish_turn(session, outcome, "", "");
                } else {
                    session.conv.end_kind = "completed".into();
                    session.conv.active = false;
                }
            } else {
                session.conv.end_kind = "completed".into();
            }
            session.conv.total = Some(row.tokens);
            session.conv.turn_tokens = Some(query_turn_tokens(db, &row.id, user_seq)?);
            session.conv.at = row.updated.max(0) as u64;
            session.updated = row.updated;
            session.active_flag = row.active;
            return Ok(session.snapshot(&row.id, timestamp));
        }

        if user_seq != session.turn.user_seq && (user_seq > 0 || row.active) {
            session.conv.begin(true);
            session.turn = TurnState::new(user_seq, started_at);
        } else if row.active && !session.conv.active {
            session.conv.begin(true);
            session.turn.ended = false;
            session.turn.waiting = false;
        }

        let scan = row.active
            || (was_active && !row.active)
            || (existed && changed && !session.turn.ended);
        if scan {
            scan_turn(db, &row.id, &mut session.turn, &mut session.conv, timestamp)?;
        }

        if user_seq > 0 && !session.turn.ended && !row.active {
            if let Some((_, outcome, error_type, error_message)) =
                query_idle(db, &row.id, user_seq)?
            {
                finish_turn(session, &outcome, &error_type, &error_message);
            } else if was_active {
                let outcome = row.idle_outcome.as_deref().unwrap_or("interrupted");
                finish_turn(session, outcome, "", "");
            }
        }

        session.conv.total = Some(row.tokens);
        session.conv.turn_tokens = Some(query_turn_tokens(db, &row.id, user_seq)?);
        session.conv.at = session.conv.at.max(row.updated.max(0) as u64);
        session.updated = row.updated;
        session.active_flag = row.active;
        Ok(session.snapshot(&row.id, timestamp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("opencode");
        fs::create_dir_all(&data).unwrap();
        let path = data.join("opencode.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE session_v2(
                id TEXT PRIMARY KEY, parent_id TEXT, time_created INTEGER, time_updated INTEGER,
                time_busy INTEGER, time_idle INTEGER, idle_outcome TEXT, time_archived INTEGER,
                tokens_input INTEGER DEFAULT 0, tokens_output INTEGER DEFAULT 0,
                tokens_reasoning INTEGER DEFAULT 0, tokens_cache_read INTEGER DEFAULT 0,
                tokens_cache_write INTEGER DEFAULT 0
            );
            CREATE TABLE session_message(
                id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER,
                time_created INTEGER, time_updated INTEGER, data TEXT
            );
            CREATE TABLE session_part(
                message_id TEXT, ordinal INTEGER, session_id TEXT, type TEXT,
                time_created INTEGER, time_updated INTEGER, data TEXT,
                PRIMARY KEY(message_id, ordinal)
            );",
        )
        .unwrap();
        (dir, path)
    }

    fn active_session(db: &Connection, base: i64) {
        db.execute_batch(&format!(
            "INSERT INTO session_v2(id,parent_id,time_created,time_updated,time_busy,time_idle,
                tokens_input,tokens_output,tokens_reasoning,tokens_cache_read)
             VALUES('ses_1',NULL,{0},{1},{2},NULL,100,20,5,200);
             INSERT INTO session_message VALUES
                ('m1','ses_1','user',1,{0},{0},'{{}}'),
                ('m2','ses_1','assistant',2,{3},{3},
                 '{{\"finish\":\"tool-calls\",\"tokens\":{{\"input\":40,\"output\":10,\"reasoning\":2,\"cache\":{{\"read\":50,\"write\":0}}}}}}');
             INSERT INTO session_part VALUES
                ('m2',1,'ses_1','tool',{4},{4},
                 '{{\"name\":\"shell\",\"state\":{{\"status\":\"running\",\"input\":{{\"command\":\"cargo test --token=secret\",\"output\":\"secret output\"}}}}}}'),
                ('m2',2,'ses_1','text',{3},{3},
                 '{{\"type\":\"text\",\"text\":\"正在运行回归测试。\"}}');",
            base,
            base + 3000,
            base + 3000,
            base + 1000,
            base + 1100,
        ))
        .unwrap();
    }

    #[test]
    fn active_feed_is_safe_and_tracks_turn_state() {
        let (dir, path) = database();
        let db = Connection::open(&path).unwrap();
        let base = now() as i64 - 10_000;
        active_session(&db, base);
        let mut adapter = Opencode::default();
        let host = adapter.tick(dir.path());
        assert!(host.connected);
        assert_eq!(host.account["quota"], json!([]));
        let conversations = host.conversations.as_ref().unwrap();
        assert_eq!(conversations.len(), 1);
        let value = &conversations[0];
        assert_eq!(value["id"], "ses_1");
        assert_eq!(value["work"]["active"], true);
        assert_eq!(value["work"]["opencode"]["waiting"], false);
        assert_eq!(value["work"]["opencode"]["count"], 0);
        assert_eq!(
            value["work"]["opencode"]["progress"]["detail"]["kind"],
            "commandExecution"
        );
        assert_eq!(
            value["work"]["opencode"]["progress"]["detail"]["label"],
            "cargo test"
        );
        assert_eq!(
            value["work"]["opencode"]["progress"]["note"],
            "正在运行回归测试。"
        );
        assert_eq!(
            value["closureCompanion"]["tokenUsage"],
            json!({"total":325,"turn":102})
        );
        let serialized = host.instance.clone()
            + &conversations
                .iter()
                .map(|v| v.to_string())
                .collect::<String>();
        assert!(!serialized.contains("secret"));
        assert!(!serialized.contains("cargo test --token"));

        db.execute_batch(&format!(
            "UPDATE session_part SET data='{{\"name\":\"shell\",\"state\":{{\"status\":\"completed\",\"input\":{{\"command\":\"cargo test --token=secret\",\"output\":\"secret output\"}}}}}}'
               WHERE message_id='m2' AND ordinal=1;
             UPDATE session_v2 SET time_updated={} WHERE id='ses_1';",
            base + 4000,
        ))
        .unwrap();
        let host = adapter.tick(dir.path());
        let value = &host.conversations.as_ref().unwrap()[0];
        assert_eq!(value["tools"], json!({"ok":1,"fail":0}));
        assert_eq!(value["work"]["opencode"]["count"], 1);
        assert_eq!(value["work"]["opencode"]["action"], "commandExecution");
    }

    #[test]
    fn completed_failed_and_followup_turns_emit_terminal_counts() {
        let (dir, path) = database();
        let db = Connection::open(&path).unwrap();
        let base = now() as i64 - 10_000;
        active_session(&db, base);
        let mut adapter = Opencode::default();
        adapter.tick(dir.path());
        db.execute_batch(&format!(
            "INSERT INTO session_message VALUES('m3','ses_1','idle',3,{0},{0},
                '{{\"outcome\":\"failed\",\"error\":{{\"type\":\"provider.no-route\",\"message\":\"secret model detail\"}}}}');
             UPDATE session_v2 SET time_updated={0},time_idle={0},idle_outcome='failed',tokens_input=150 WHERE id='ses_1';",
            base + 6000,
        ))
        .unwrap();
        let host = adapter.tick(dir.path());
        let value = &host.conversations.as_ref().unwrap()[0];
        assert_eq!(value["work"]["active"], false);
        assert_eq!(value["turnEnd"]["seq"], 1);
        assert_eq!(value["turnEnd"]["kind"], "error");
        assert_eq!(value["turnEnd"]["reason"], "找不到可用模型");
        assert_eq!(value["errors"]["count"], 1);
        assert!(!value.to_string().contains("secret model detail"));

        db.execute_batch(&format!(
            "INSERT INTO session_message VALUES
                ('m4','ses_1','user',4,{0},{0},'{{}}'),
                ('m5','ses_1','idle',5,{1},{1},'{{\"outcome\":\"succeeded\"}}');
             UPDATE session_v2 SET time_updated={1},time_busy={0},time_idle={1},idle_outcome='succeeded' WHERE id='ses_1';",
            base + 7000,
            base + 8000,
        ))
        .unwrap();
        let host = adapter.tick(dir.path());
        let value = &host.conversations.as_ref().unwrap()[0];
        assert_eq!(value["turnStartSeq"], 2);
        assert_eq!(value["turnEnd"]["seq"], 2);
        assert_eq!(value["turnEnd"]["kind"], "completed");
        assert_eq!(value["work"]["active"], false);
    }

    #[test]
    fn question_tools_and_final_or_error_text_stay_out_of_progress() {
        let (dir, path) = database();
        let db = Connection::open(&path).unwrap();
        let base = now() as i64 - 10_000;
        db.execute_batch(&format!(
            "INSERT INTO session_v2(id,parent_id,time_created,time_updated,time_busy,time_idle)
             VALUES('ses_q',NULL,{0},{1},{1},NULL);
             INSERT INTO session_message VALUES
                ('q1','ses_q','user',1,{0},{0},'{{}}'),
                ('q2','ses_q','assistant',2,{2},{2},'{{\"finish\":\"tool-calls\"}}'),
                ('q3','ses_q','assistant',3,{3},{3},'{{\"finish\":\"error\"}}'),
                ('q4','ses_q','assistant',4,{4},{4},'{{\"finish\":\"stop\"}}');
             INSERT INTO session_part VALUES
                ('q2',1,'ses_q','tool',{2},{2},
                 '{{\"name\":\"question\",\"state\":{{\"status\":\"running\",\"input\":{{\"questions\":\"secret question\"}}}}}}'),
                ('q2',2,'ses_q','text',{2},{2},
                 '{{\"type\":\"text\",\"text\":\"正在确认选项。\"}}'),
                ('q3',1,'ses_q','text',{3},{3},
                 '{{\"type\":\"text\",\"text\":\"error detail must stay private\"}}'),
                ('q4',1,'ses_q','text',{4},{4},
                 '{{\"type\":\"text\",\"text\":\"final answer must stay private\"}}');",
            base,
            base + 300,
            base + 100,
            base + 200,
            base + 250,
        ))
        .unwrap();
        let mut adapter = Opencode::default();
        let host = adapter.tick(dir.path());
        let value = &host.conversations.as_ref().unwrap()[0];
        assert_eq!(value["work"]["opencode"]["waiting"], true);
        assert_eq!(value["userInput"], json!({"seq":1,"scene":"question"}));
        assert_eq!(
            value["work"]["opencode"]["progress"]["note"],
            "正在确认选项。"
        );
        assert!(!value.to_string().contains("secret question"));
        assert!(!value.to_string().contains("error detail"));
        assert!(!value.to_string().contains("final answer"));

        db.execute_batch(&format!(
            "UPDATE session_part SET data='{{\"name\":\"question\",\"state\":{{\"status\":\"completed\",\"input\":{{\"questions\":\"secret question\"}}}}}}'
               WHERE message_id='q2' AND ordinal=1;
             UPDATE session_v2 SET time_updated={} WHERE id='ses_q';",
            base + 400,
        ))
        .unwrap();
        let host = adapter.tick(dir.path());
        let value = &host.conversations.as_ref().unwrap()[0];
        assert_eq!(value["work"]["opencode"]["waiting"], false);
        assert_eq!(value["userInput"], json!({"seq":2,"scene":"answer"}));
        assert_eq!(value["tools"], json!({"ok":1,"fail":0}));
    }

    #[test]
    fn missing_and_incompatible_databases_are_reported_separately() {
        let dir = tempfile::tempdir().unwrap();
        let mut adapter = Opencode::default();
        assert!(!adapter.tick(dir.path()).connected);

        let broken = dir.path().join("opencode");
        fs::create_dir_all(&broken).unwrap();
        Connection::open(broken.join("opencode.db")).unwrap();
        let host = adapter.tick(dir.path());
        assert!(!host.connected);
        assert_eq!(host.account["taskFeedUnavailable"], true);
    }
}
