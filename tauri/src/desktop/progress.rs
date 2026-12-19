//! Details are optional and scoped to one active turn. Never send a raw
//! shell command, diff, tool output or private reasoning to the webview.
use super::{open, Path};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

pub fn progress(home: &Path, thread: &str, turn: &str) -> rusqlite::Result<Value> {
    let db = open(home, "thread_history_")?;
    // Attaching to a running renderer can give us a thread without a turn ID.
    let active: String = db.query_row(
        "SELECT turn_id FROM thread_turns WHERE thread_id=?1 AND status='inProgress'
         ORDER BY rollout_ordinal DESC LIMIT 1",
        [thread],
        |r| r.get(0),
    )?;
    if !turn.is_empty() && active != turn {
        return Ok(Value::Null);
    }
    details(&db, thread, &active)
}

fn details(db: &Connection, thread: &str, turn: &str) -> rusqlite::Result<Value> {
    let note = db
        .query_row(
            "SELECT substr(json_extract(item_json,'$.text'),1,512)
         FROM thread_items WHERE thread_id=?1 AND turn_id=?2 AND item_type='agentMessage'
         AND json_valid(item_json) AND json_extract(item_json,'$.phase')='commentary'
         ORDER BY rollout_ordinal DESC LIMIT 1",
            [thread, turn],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|text| summary(&text));
    // Select by ordinal first. Avoid parsing every historical command output
    // and patch in this turn each time we poll.
    let sql = "WITH latest AS (
            SELECT item_type,item_json FROM thread_items
            WHERE thread_id=?1 AND turn_id=?2 AND item_type IN
              ('fileChange','commandExecution','mcpToolCall','webSearch','imageView','imageGeneration','contextCompaction')
            ORDER BY rollout_ordinal DESC LIMIT 1
         )
         SELECT item_type,
            CASE item_type
              WHEN 'fileChange' THEN json_extract(item_json,'$.changes[0].path')
              WHEN 'commandExecution' THEN substr(json_extract(item_json,'$.command'),1,4096)
              WHEN 'webSearch' THEN coalesce(json_extract(item_json,'$.query'),
                json_extract(item_json,'$.action.query'),json_extract(item_json,'$.action.queries[0]'))
              WHEN 'mcpToolCall' THEN json_extract(item_json,'$.tool')
              WHEN 'imageView' THEN json_extract(item_json,'$.path')
              WHEN 'imageGeneration' THEN coalesce(json_extract(item_json,'$.savedPath'),
                json_extract(item_json,'$.path'))
            END,
            json_array_length(item_json,'$.changes'),
            json_extract(item_json,'$.commandActions[0].type'),
            json_extract(item_json,'$.commandActions[0].path'),
            json_extract(item_json,'$.status')
         FROM latest WHERE json_valid(item_json)";
    let detail = db
        .query_row(sql, [thread, turn], action_detail)
        .optional()?;
    Ok(json!({"note":note,"detail":detail}))
}

fn action_detail(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let mut kind: String = row.get(0)?;
    let raw: Option<String> = row.get(1)?;
    let status: Option<String> = row.get(5)?;
    let label = match kind.as_str() {
        "fileChange" => {
            let count = row.get::<_, Option<u64>>(2)?.unwrap_or(1);
            raw.as_deref().and_then(filename).map(|name| {
                if count > 1 {
                    format!("{name} 等 {count} 个文件")
                } else {
                    name
                }
            })
        }
        "commandExecution" if row.get::<_, Option<String>>(3)?.as_deref() == Some("read") => {
            kind = "fileRead".into();
            row.get::<_, Option<String>>(4)?
                .as_deref()
                .and_then(filename)
        }
        "commandExecution" => raw.as_deref().and_then(command_label),
        "webSearch" | "mcpToolCall" => raw.as_deref().and_then(summary),
        "imageView" | "imageGeneration" => raw.as_deref().and_then(filename),
        _ => None,
    };
    Ok(json!({
        "kind":kind,
        "label":label,
        "running":status.as_deref()==Some("inProgress"),
        "failed":status.as_deref()==Some("failed")
    }))
}

fn shorten(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

pub(crate) fn summary(text: &str) -> Option<String> {
    let text = text.split("```").next()?.replace(['`', '*'], "");
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = line.to_ascii_lowercase();
    if line.is_empty()
        || [
            "sk-",
            "ghp_",
            "github_pat_",
            "bearer ",
            "password=",
            "token=",
            "api_key=",
            "://",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return None;
    }
    Some(shorten(&line, 56))
}

pub(crate) fn filename(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next()?;
    (!name.is_empty() && !name.chars().any(char::is_control)).then(|| shorten(name, 40))
}

// Only expose the executable name and one simple argument. Never scan later
// lines for a command: they can be script bodies or heredoc data.
pub(crate) fn command_label(raw: &str) -> Option<String> {
    let mut outer = shlex::Shlex::new(raw);
    let shell = outer.next()?;
    let script = if matches!(shell.rsplit('/').next()?, "sh" | "bash" | "zsh" | "dash")
        && matches!(outer.next().as_deref(), Some("-lc" | "-c"))
    {
        outer.next()?
    } else {
        raw.to_owned()
    };
    let line = script.lines().find(|s| !s.trim().is_empty())?;
    let args = shlex::split(line)?;
    for part in args.split(|s| matches!(s.as_str(), "&&" | "||" | ";" | "|")) {
        let mut words = part
            .iter()
            .map(String::as_str)
            .skip_while(|s| s.contains('=') || *s == "env");
        let Some(mut bin) = words.next().and_then(|s| s.rsplit('/').next()) else {
            continue;
        };
        if bin == "cd" && part.len() < args.len() {
            continue;
        }
        if bin == "timeout"
            && words
                .clone()
                .next()?
                .starts_with(|c: char| c.is_ascii_digit())
        {
            words.next();
            bin = words.next()?.rsplit('/').next()?;
        }
        let bin = command_word(bin)?;
        if !matches!(bin.as_str(), "echo" | "printf" | "export" | "read" | "eval") {
            if let Some(arg) = words.next().and_then(command_word) {
                return Some(format!("{bin} {arg}"));
            }
        }
        return Some(bin);
    }
    None
}

fn command_word(word: &str) -> Option<String> {
    if word.contains("://") || word.contains('=') || word.contains('$') {
        return None;
    }
    let name = word.rsplit(['/', '\\']).next()?;
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || "_.:-+".contains(c))
    {
        return None;
    }
    summary(name).map(|s| shorten(&s, 32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_command_labels_only_show_the_first_safe_argument() {
        for (command, expected) in [
            (
                "/usr/bin/bash -lc 'cd tauri && KEY=secret cargo test --locked codex'",
                "cargo test",
            ),
            ("python3 -m pytest -q tests/test_widget.py", "python3 -m"),
            ("npm run test:unit -- --token secret", "npm run"),
            ("node --test /private/spec/codex.test.cjs", "node --test"),
            (
                "timeout 32s target/debug/closure-companion-tauri --smoke --canvas",
                "closure-companion-tauri --smoke",
            ),
            ("rg -n pattern .", "rg -n"),
            ("pwd", "pwd"),
            ("cat /private/app/main.js", "cat main.js"),
            ("echo secret", "echo"),
            ("curl https://private.example/path", "curl"),
            ("tool --token=secret", "tool"),
            ("tool ghp_secret", "tool"),
            ("python - <<'PY'\nprint('private')\nPY", "python -"),
        ] {
            assert_eq!(command_label(command).as_deref(), Some(expected));
        }
        assert_eq!(summary("TOKEN=secret"), None);
    }

    #[test]
    fn codex_progress_only_uses_current_public_fields() -> rusqlite::Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join("thread_history_12.sqlite"))?;
        db.execute_batch(r#"
          CREATE TABLE thread_turns(thread_id,turn_id,status,rollout_ordinal);
          CREATE TABLE thread_items(thread_id,turn_id,item_type,rollout_ordinal,item_json);
          INSERT INTO thread_turns VALUES ('a','live','inProgress',1);
          INSERT INTO thread_items VALUES
            ('a','live','agentMessage',1,'{"phase":"commentary","text":"上一步"}'),
            ('a','live','agentMessage',2,'{"phase":"commentary","text":"正在检查拖动逻辑。"}'),
            ('a','live','fileChange',3,'{"changes":[{"path":"/private/app/drag.js","diff":"secret"},{"path":"layout.js"}],"status":"completed"}'),
            ('a','live','reasoning',4,'{"text":"secret"}'),
            ('a','live','agentMessage',5,'{"phase":"final_answer","text":"secret"}'),
            ('a','live','userMessage',6,'{"text":"secret"}'),
            ('a','old','agentMessage',7,'{"phase":"commentary","text":"secret"}'),
            ('b','live','agentMessage',8,'{"phase":"commentary","text":"secret"}');
        "#)?;
        let get = || progress(dir.path(), "a", "live");
        assert_eq!(
            get()?,
            json!({"note":"正在检查拖动逻辑。","detail":{"kind":"fileChange","label":"drag.js 等 2 个文件","running":false,"failed":false}})
        );
        assert_eq!(progress(dir.path(), "a", "old")?, Value::Null);
        db.execute(r#"INSERT INTO thread_items VALUES ('a','live','commandExecution',9,'{"command":"TOKEN=secret cargo test codex","status":"inProgress","aggregatedOutput":"secret"}')"#,[])?;
        let data = get()?;
        assert_eq!(data["detail"]["label"], "cargo test");
        assert_eq!(data["detail"]["running"], true);
        assert!(!data.to_string().contains("secret"));
        for (kind, item, expected) in [
            (
                "webSearch",
                json!({"action":{"query":"Rust 文档"}}),
                json!("Rust 文档"),
            ),
            (
                "mcpToolCall",
                json!({"tool":"lookup","arguments":"secret"}),
                json!("lookup"),
            ),
            (
                "imageView",
                json!({"path":"/private/demo.png"}),
                json!("demo.png"),
            ),
            (
                "imageGeneration",
                json!({"savedPath":"/private/art.png","result":"secret"}),
                json!("art.png"),
            ),
            ("contextCompaction", json!({}), Value::Null),
            ("webSearch", json!({"query":"TOKEN=secret"}), Value::Null),
        ] {
            db.execute(
                "INSERT INTO thread_items SELECT 'a','live',?1,max(rollout_ordinal)+1,?2 FROM thread_items",
                [kind, &item.to_string()],
            )?;
            let detail = &get()?["detail"];
            assert_eq!(detail["kind"], kind);
            assert_eq!(detail["label"], expected);
            assert!(!detail.to_string().contains("secret"));
        }
        Ok(())
    }
}
