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
            END,
            json_array_length(item_json,'$.changes'),
            json_extract(item_json,'$.commandActions[0].type'),
            json_extract(item_json,'$.commandActions[0].path'),
            json_extract(item_json,'$.status')
         FROM latest WHERE json_valid(item_json)";
    let detail = db
        .query_row(sql, [thread, turn], action_detail)
        .optional()?
        .flatten();
    Ok(json!({"note":note,"detail":detail}))
}

fn action_detail(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Value>> {
    let kind: String = row.get(0)?;
    let Some(raw) = row.get::<_, Option<String>>(1)? else {
        return Ok(None);
    };
    let status: Option<String> = row.get(5)?;
    let label = if kind == "fileChange" {
        let count = row.get::<_, Option<u64>>(2)?.unwrap_or(1);
        filename(&raw).map(|name| {
            if count > 1 {
                format!("修改 {name} 等 {count} 个文件")
            } else {
                format!("修改 {name}")
            }
        })
    } else if row.get::<_, Option<String>>(3)?.as_deref() == Some("read") {
        row.get::<_, Option<String>>(4)?
            .as_deref()
            .and_then(filename)
            .map(|name| format!("查看 {name}"))
    } else {
        command_label(&raw)
    };
    Ok(label.map(|label| {
        json!({
            "label":label,
            "running":status.as_deref()==Some("inProgress"),
            "failed":status.as_deref()==Some("failed")
        })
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

fn summary(text: &str) -> Option<String> {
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

fn filename(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next()?;
    (!name.is_empty() && !name.chars().any(char::is_control)).then(|| shorten(name, 40))
}

// Recognize common test runners, but only pass through simple target names.
// In particular, do not echo environment assignments, flags or their values.
fn command_label(raw: &str) -> Option<String> {
    let outer = shlex::split(raw)?;
    let shell = outer.first()?.rsplit('/').next()?;
    let script = if matches!(shell, "sh" | "bash" | "zsh" | "dash")
        && matches!(outer.get(1)?.as_str(), "-lc" | "-c")
    {
        outer.get(2)?.as_str()
    } else {
        raw
    };
    let mut fallback = None;
    for line in script.lines() {
        let Some(args) = shlex::split(line) else {
            continue;
        };
        for part in args.split(|arg| matches!(arg.as_str(), "&&" | "||" | ";" | "|")) {
            let mut args = part
                .iter()
                .map(String::as_str)
                .skip_while(|w| w.contains('=') || *w == "env");
            let Some(bin) = args.next().and_then(|s| s.rsplit('/').next()) else {
                continue;
            };
            let (bin, mut args) = if bin == "timeout" {
                args.next()?;
                (args.next()?.rsplit('/').next()?, args.peekable())
            } else {
                (bin, args.peekable())
            };
            let runner = match (bin, args.peek().copied()) {
                ("cargo", Some("test")) => {
                    args.next();
                    "cargo test"
                }
                ("cargo", Some("build" | "check" | "clippy" | "fmt")) => {
                    fallback = Some(format!("cargo {}", args.next()?));
                    continue;
                }
                ("node", Some("--test")) => {
                    args.next();
                    "node --test"
                }
                ("python" | "python3", Some("-m")) => {
                    args.next();
                    match args.next() {
                        Some("pytest") => "pytest",
                        Some("unittest") => "unittest",
                        _ => continue,
                    }
                }
                ("npm" | "yarn" | "pnpm" | "bun", Some("run")) => {
                    args.next();
                    let script = args.next()?;
                    if script == "test"
                        || script.starts_with("test:")
                            && script
                                .chars()
                                .all(|ch| ch.is_ascii_alphanumeric() || ":_-".contains(ch))
                    {
                        return Some(test_label(
                            &format!("{bin} run {}", shorten(script, 24)),
                            args,
                        ));
                    }
                    continue;
                }
                ("npm" | "yarn" | "pnpm" | "bun" | "go", Some("test")) => {
                    args.next();
                    return Some(test_label(&format!("{bin} test"), args));
                }
                ("pytest" | "vitest" | "jest", _) => bin,
                ("git", Some("diff" | "status" | "commit" | "log")) => {
                    fallback = Some(format!("git {}", args.next()?));
                    continue;
                }
                ("closure-companion-tauri", Some("--smoke")) => {
                    return Some(
                        if args.any(|a| a == "--canvas") {
                            "Canvas 冒烟测试"
                        } else {
                            "WebGL 冒烟测试"
                        }
                        .into(),
                    )
                }
                _ => continue,
            };
            return Some(test_label(runner, args));
        }
    }
    fallback
}

fn test_label<'a>(runner: &str, args: impl Iterator<Item = &'a str>) -> String {
    for arg in args {
        if matches!(
            arg,
            "--locked"
                | "--offline"
                | "--release"
                | "--workspace"
                | "--lib"
                | "--quiet"
                | "-q"
                | "-k"
                | "--test"
                | "--bin"
                | "-p"
                | "--package"
                | "--run"
                | "--"
                | "--ignored"
        ) {
            continue;
        }
        if !arg.starts_with('-')
            && arg
                .chars()
                .all(|c| c.is_alphanumeric() || "_:./-".contains(c))
        {
            if let Some(name) = filename(arg) {
                return format!("{runner} {name}");
            }
        }
        break;
    }
    runner.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_test_names_omit_shell_arguments() {
        for (command, expected) in [
            ("/usr/bin/bash -lc 'cd tauri && KEY=secret cargo test --locked --offline codex -- --ignored'", "cargo test codex"),
            ("python3 -m pytest -q tests/test_widget.py::test_drag", "pytest test_widget.py::test_drag"),
            ("npm run test:unit -- --token secret", "npm run test:unit"),
            ("node --test /private/spec/codex.test.cjs", "node --test codex.test.cjs"),
            ("timeout 32s target/debug/closure-companion-tauri --smoke --canvas", "Canvas 冒烟测试"),
            ("cargo test --config secret", "cargo test"),
        ]{
            assert_eq!(command_label(command).as_deref(),Some(expected));
        }
        assert_eq!(command_label("echo secret"), None);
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
            json!({"note":"正在检查拖动逻辑。","detail":{"label":"修改 drag.js 等 2 个文件","running":false,"failed":false}})
        );
        assert_eq!(progress(dir.path(), "a", "old")?, Value::Null);
        db.execute(r#"INSERT INTO thread_items VALUES ('a','live','commandExecution',9,'{"command":"TOKEN=secret cargo test codex","status":"inProgress","aggregatedOutput":"secret"}')"#,[])?;
        let data = get()?;
        assert_eq!(data["detail"]["label"], "cargo test codex");
        assert_eq!(data["detail"]["running"], true);
        assert!(!data.to_string().contains("secret"));
        Ok(())
    }
}
