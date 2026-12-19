//! Read-only task feed for Linux ChatGPT, including ordinary desktop launches.
mod progress;
pub use progress::progress;
pub(crate) use progress::{command_label, filename, summary};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

// Prefer the newest generation. Falling back to an older database can
// replay stale "in progress" turns after a migration.
fn open(home: &Path, prefix: &str) -> rusqlite::Result<Connection> {
    let (_, path) = std::fs::read_dir(home)
        .map_err(|_| rusqlite::Error::InvalidPath(home.into()))?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name
                .to_str()?
                .strip_prefix(prefix)?
                .strip_suffix(".sqlite")?
                .parse::<u32>()
                .ok()?;
            entry
                .file_type()
                .ok()?
                .is_file()
                .then(|| (version, entry.path()))
        })
        .max()
        .ok_or_else(|| rusqlite::Error::InvalidPath(home.join(prefix)))?;
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(50))?;
    Ok(db)
}

// The lifecycle feed still works if detailed progress is unavailable.
pub fn events(home: &Path) -> rusqlite::Result<Vec<Value>> {
    let state = open(home, "state_").ok();
    let history = open(home, "thread_history_")?;
    // The history projection can precede the thread index (including for a
    // whole live conversation). Use the index only to enrich/filter turns.
    let mut threads = history.prepare(
        "SELECT thread_id, turn_id, status, started_at, completed_at FROM thread_turns t
         WHERE NOT EXISTS (SELECT 1 FROM thread_turns newer WHERE newer.thread_id=t.thread_id
            AND newer.rollout_ordinal>t.rollout_ordinal)
         ORDER BY (status='inProgress') DESC, started_at DESC LIMIT 128",
    )?;
    let mut metadata = state.as_ref().and_then(|db| {
        db.prepare(
            "SELECT tokens_used, archived, originator, thread_source FROM threads WHERE id=?1",
        )
        .ok()
    });
    let mut last = history
        .prepare(
            "SELECT item_type,created_at_ms FROM thread_items
        WHERE thread_id=?1 AND turn_id=?2 ORDER BY rollout_ordinal DESC LIMIT 1",
        )
        .ok();
    // Count observed actions, never infer a total number of planned steps.
    let mut actions = history.prepare(
        "SELECT item_type, COUNT(*), MAX(rollout_ordinal) FROM thread_items
         WHERE thread_id=?1 AND turn_id=?2 AND item_type IN
         ('commandExecution','fileChange','mcpToolCall','webSearch','imageView','imageGeneration','contextCompaction')"
    ).ok();
    let mut events = vec![];
    let mut rows = threads.query([])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let tokens = if let Some(metadata) = metadata.as_mut() {
            match metadata
                .query_row([&id], |r| {
                    Ok((
                        r.get::<_, Option<u64>>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                })
                .optional()?
            {
                Some((tokens, false, origin, source))
                    if matches!(
                        origin.as_deref(),
                        Some("Codex Desktop" | "codex_work_desktop")
                    ) && matches!(source.as_deref(), None | Some("user")) =>
                {
                    tokens
                }
                None => None,
                _ => continue,
            }
        } else {
            None
        };
        count += 1;
        if count > 16 {
            break;
        }
        let key: String = row.get(1)?;
        let status: String = row.get(2)?;
        let start = row.get::<_, u64>(3)? * 1000;
        let end: Option<u64> = row.get(4)?;
        events.push(json!({"thread":id,"turn":key,"kind":"start","at":start}));
        let mut at = end.map(|v| v * 1000).unwrap_or(start);
        if let Some(last) = last.as_mut() {
            if let Some((kind, time)) = last
                .query_row([&id, &key], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?))
                })
                .optional()?
            {
                at = at.max(time);
                if kind == "agentMessage" && end.is_none() {
                    events.push(json!({"thread":id,"turn":key,"kind":"output","at":time}));
                }
            }
        }
        if status == "inProgress" {
            if let Some(actions) = actions.as_mut() {
                let (action, count) = actions.query_row([&id, &key], |r| {
                    Ok((r.get::<_, Option<String>>(0)?, r.get::<_, u64>(1)?))
                })?;
                events.push(json!({"thread":id,"turn":key,"kind":"activity","action":action,"count":count,"at":at}));
            }
        }
        events.push(json!({"thread":id,"turn":key,"kind":"usage","total":tokens,"at":at}));
        if status != "inProgress" {
            events.push(json!({"thread":id,"turn":key,"kind":"end","status":status,"at":at}));
        }
    }
    Ok(events)
}

#[test]
fn codex_turn_before_thread_index() -> rusqlite::Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    Connection::open(home.join("state_5.sqlite"))?.execute_batch(
        "CREATE TABLE threads(id, tokens_used, archived, originator, thread_source);
         INSERT INTO threads VALUES ('review', 1, 0, 'Codex Desktop', 'guardian_review');",
    )?;
    let db = Connection::open(home.join("thread_history_1.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE thread_turns(thread_id, turn_id, status, started_at, completed_at, rollout_ordinal);
         CREATE TABLE thread_items(thread_id, turn_id, item_type, created_at_ms, rollout_ordinal);
         INSERT INTO thread_turns VALUES ('review','r','inProgress',5,NULL,1),
            ('chat','old','completed',1,2,1), ('chat','current','inProgress',3,NULL,2);
         INSERT INTO thread_items VALUES ('chat','current','commandExecution',3100,1),
            ('chat','current','fileChange',3500,2),('chat','current','agentMessage',4000,3);"
    )?;
    let active = events(home)?;
    assert!(active.iter().all(|e| e["turn"] == "current"));
    assert!(active.iter().any(|e| e["kind"] == "output"));
    assert!(active
        .iter()
        .any(|e| e["action"] == "fileChange" && e["count"] == 2));
    assert!(!active.iter().any(|e| e["kind"] == "end"));
    db.execute(
        "UPDATE thread_turns SET status='completed', completed_at=6 WHERE turn_id='current'",
        [],
    )?;
    let done = events(home)?;
    assert!(done.iter().any(|e| e["kind"] == "end" && e["at"] == 6000));
    Ok(())
}

#[test]
fn codex_new_history_version_without_optional_tables() -> rusqlite::Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    Connection::open(home.join("thread_history_9.sqlite"))?;
    Connection::open(home.join("thread_history_10.sqlite"))?.execute_batch(
        "CREATE TABLE thread_turns(thread_id, turn_id, status, started_at, completed_at, rollout_ordinal);
         INSERT INTO thread_turns VALUES ('chat','current','inProgress',3,NULL,2);"
    )?;
    let active = events(home)?;
    assert!(active
        .iter()
        .any(|e| e["turn"] == "current" && e["kind"] == "start"));
    Connection::open(home.join("thread_history_11.sqlite"))?;
    assert!(events(home).is_err());
    Ok(())
}

#[test]
#[ignore = "requires a running ordinary ChatGPT with an active turn"]
fn codex_detects_existing_desktop() {
    let (_, _, home) = crate::platform::desktop_instance().expect("desktop not found");
    let data = events(&home).expect("desktop metadata unavailable");
    assert!(data.iter().any(|e| e["kind"] == "usage"));
    let tmp = tempfile::tempdir().unwrap();
    let mut codex = crate::codex::Codex::default();
    let host = codex.tick(tmp.path());
    assert!(host.connected && !codex.using_renderer());
    let hub = crate::linked::Hub::default();
    hub.set(0, host);
    let snapshot = hub.snapshot(crate::settings::Settings {
        codex_linked: true,
        ..Default::default()
    });
    assert_eq!(snapshot["work"]["active"], true);
    assert!(snapshot["work"]["codex"]["startedAt"].is_u64());
    assert!(snapshot["work"]["codex"]["count"].is_u64());
    assert!(snapshot["work"]["codex"]["progress"].is_object());
    assert!(matches!(
        snapshot["work"]["mode"].as_str(),
        Some("thinking" | "outputting")
    ));
}
