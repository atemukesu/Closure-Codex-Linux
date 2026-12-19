use std::{fs, io::Write, path::Path};
#[cfg(windows)]
use std::{
    io::Read,
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use crate::install::Product;
use serde::Deserialize;

use crate::{install::Installs, platform};

macro_rules! theme_files {
    ($($path:literal),+ $(,)?) => {
        &[$(($path, include_bytes!(concat!("../../themes/", $path)).as_slice())),+]
    };
}

const THEME_FILES: &[(&str, &[u8])] = theme_files![
    "windows-profile.cjs",
    "codex/attach.cjs",
    "codex/cdp.cjs",
    "codex/decoration.css",
    "codex/decoration.mjs",
    "codex/official-runtime.cjs",
    "codex/palette.cjs",
    "codex/palette/closure-dark.txt",
    "codex/palette/LICENSE",
    "codex/renderer-payload.cjs",
    "codex/theme-launcher.cjs",
    "dsh/desktop.cjs",
    "dsh/renderer.js",
    "dsh/src/theme.mjs",
    "dsh/src/palette.mjs",
    "dsh/src/theme.css",
    "workbuddy/lib/attach.cjs",
    "workbuddy/lib/cdp.cjs",
    "workbuddy/lib/launcher.cjs",
    "workbuddy/lib/renderer-payload.cjs",
    "workbuddy/lib/windows.cjs",
    "workbuddy/src/controller.mjs",
    "workbuddy/src/palette.mjs",
    "workbuddy/src/theme.css",
    "workbuddy/LICENSE",
    "antigravity/theme.cjs",
    "antigravity/theme.css",
];

const DSH_RUNTIME_FILES: &[(&str, &[u8])] = &[
    (
        "dsh/runtime/linked-state.cjs",
        include_bytes!("../../shared/companion/linked-state.cjs"),
    ),
    (
        "dsh/runtime/error-summary.cjs",
        include_bytes!("../../shared/companion/error-summary.cjs"),
    ),
];

#[cfg(windows)]
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Runs a theme helper and collects its output, killing it once it outlives the timeout.
#[cfg(windows)]
fn run_within(command: &mut Command, timeout: Duration) -> std::io::Result<Option<Output>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        let _ = out_tx.send(buffer);
    });
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        let _ = err_tx.send(buffer);
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(50));
    };
    // A helper can leave a client it started holding the pipes, so never wait for EOF forever.
    let grace = Duration::from_secs(2);
    Ok(Some(Output {
        status,
        stdout: out_rx.recv_timeout(grace).unwrap_or_default(),
        stderr: err_rx.recv_timeout(grace).unwrap_or_default(),
    }))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Codex,
    Dsh,
    WorkBuddy,
    Antigravity,
    Opencode,
}

impl Agent {
    pub fn setting(self) -> &'static str {
        match self {
            Self::Codex => "codexLinked",
            Self::Dsh => "dshLinked",
            Self::WorkBuddy => "workbuddyLinked",
            Self::Antigravity => "antigravityLinked",
            Self::Opencode => "opencodeLinked",
        }
    }

    pub fn open(
        self,
        installs: &Installs,
        theme_enabled: bool,
        owner: isize,
    ) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let _ = owner;
            return match self {
                Self::Codex => platform::launch_codex(&installs.local, theme_enabled),
                Self::Opencode => platform::launch_opencode(),
                _ => Err("Linux 目前仅支持 Codex（ChatGPT）与 OpenCode。".into()),
            };
        }
        #[cfg(windows)]
        match self {
            Self::Opencode => Err("Windows 版暂不支持 OpenCode 联动。".into()),
            _ => self.theme(
                installs,
                if theme_enabled { "enable" } else { "link" },
                owner,
            ),
        }
    }

    #[cfg(windows)]
    fn theme(self, installs: &Installs, mode: &str, owner: isize) -> Result<(), String> {
        let (name, script) = match self {
            Self::Codex => ("Codex", "codex/theme-launcher.cjs"),
            Self::Dsh => ("DSH", "dsh/desktop.cjs"),
            Self::WorkBuddy => ("WorkBuddy", "workbuddy/lib/launcher.cjs"),
            Self::Antigravity => ("Antigravity", "antigravity/theme.cjs"),
            Self::Opencode => return Err("Windows 版暂不支持 OpenCode 联动。".into()),
        };
        let directory = installs.local.join("ClosureCompanionTauri/themes");
        install_theme_files(&directory)
            .map_err(|error| format!("桌宠内置主题写入失败（{error}）"))?;
        let mut command = platform::command(Path::new("node.exe"));
        command
            .env_remove("NODE_OPTIONS")
            .arg(directory.join(script));
        let mut codex_result = None;
        let mut dsh_executable = None;
        match self {
            Self::Codex => {
                let temp = tempfile::tempdir()
                    .map_err(|error| format!("无法创建主题结果目录（{error}）"))?;
                command
                    .args(["--mode", mode, "--from-menu", "--result"])
                    .arg(temp.path().join("result.json"));
                codex_result = Some(temp);
            }
            Self::WorkBuddy => {
                let launcher = installs.for_launch(Product::WorkBuddy, owner)?;
                command.env("CLOSURE_WORKBUDDY_EXE", launcher);
                command.args(["--mode", mode]);
            }
            Self::Dsh => {
                let executable = installs.for_launch(Product::Dsh, owner)?;
                command.env("CLOSURE_DSH_EXE", &executable).arg(mode);
                dsh_executable = Some(executable);
            }
            Self::Antigravity => {
                command.arg(mode);
            }
        }
        let output = match run_within(&mut command, LAUNCH_TIMEOUT) {
            Ok(Some(output)) => output,
            Ok(None) => return Err(format!("{name} 启动超时（30 秒），请稍后重试。")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err("请安装 Node.js 22 或更新版本，然后重启桌宠。".into())
            }
            Err(error) => return Err(format!("{name} 主题启动失败（{error}）")),
        };
        if output.status.success() {
            if let Some(executable) = dsh_executable {
                platform::show_application(&executable);
            }
            return Ok(());
        }
        if let Some(temp) = codex_result {
            if let Ok(result) = crate::settings::read_json::<serde_json::Value>(
                &temp.path().join("result.json"),
                64 * 1024,
            ) {
                if let Some(message) = result["message"].as_str() {
                    return Err(message.to_owned());
                }
            }
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(stderr
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(|line| {
                line.trim()
                    .strip_prefix("Error: ")
                    .unwrap_or(line.trim())
                    .to_owned()
            })
            .unwrap_or_else(|| format!("{name} 主题操作失败。")))
    }
}

pub(crate) fn install_theme_files(directory: &Path) -> std::io::Result<()> {
    for (relative, contents) in THEME_FILES.iter().chain(DSH_RUNTIME_FILES) {
        #[cfg(target_os = "linux")]
        if !relative.starts_with("codex/") {
            continue;
        }
        let file = directory.join(relative);
        if fs::read(&file).is_ok_and(|current| current == *contents) {
            continue;
        }
        let parent = file.parent().expect("theme file has a parent");
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(contents)?;
        temporary.persist(file)?;
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn helper_output_is_collected_and_slow_helpers_time_out() {
        let mut quick = platform::command(Path::new("cmd.exe"));
        quick.args(["/c", "echo ready"]);
        let output = run_within(&mut quick, LAUNCH_TIMEOUT)
            .unwrap()
            .expect("the helper finished");
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("ready"));

        let mut slow = platform::command(Path::new("cmd.exe"));
        slow.args(["/c", "ping -n 20 127.0.0.1 >nul"]);
        let started = Instant::now();
        assert!(run_within(&mut slow, Duration::from_secs(1))
            .unwrap()
            .is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    #[ignore = "opens the locally installed Antigravity desktop app"]
    fn launches_antigravity_with_the_embedded_theme() {
        let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        Agent::Antigravity
            .open(&Installs::new(&local), true, 0)
            .unwrap();
        let directory = local.join("ClosureAntigravityTheme");
        let session: serde_json::Value =
            crate::settings::read_json(&directory.join("session.json"), 4096).unwrap();
        let id = session["id"].as_str().unwrap();
        assert!(directory.join(format!("{id}.ready")).is_file());
    }
}
