use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{json, Value};
use x11rb::{
    connection::Connection,
    protocol::{
        shape,
        xproto::{AtomEnum, ConnectionExt},
    },
};

use crate::{
    install::Installs,
    launch,
    settings::{write_json, Settings},
    workbuddy,
};

fn xdg(key: &str, fallback: &str) -> PathBuf {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            env::home_dir()
                .expect("Linux home directory")
                .join(fallback)
        })
}

pub fn data_home() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}

pub fn set_startup(enabled: bool) -> io::Result<()> {
    let folder = xdg("XDG_CONFIG_HOME", ".config").join("autostart");
    let file = folder.join("closure-companion.desktop");
    if !enabled {
        return match fs::remove_file(file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let path = env::current_exe()?;
    let path = path
        .to_str()
        .filter(|p| !p.contains(['\n', '\r']))
        .ok_or_else(|| io::Error::other("invalid desktop path"))?;
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('\u{60}', "\\\u{60}")
        .replace('\\', "\\\\")
        .replace('%', "%%");
    fs::create_dir_all(folder)?;
    fs::write(
        file,
        format!("[Desktop Entry]\nType=Application\nName=Closure Companion\nExec=\"{escaped}\"\n"),
    )
}

pub fn show_error(message: &str) {
    eprintln!("{message}");
}
pub fn command(path: &Path) -> Command {
    Command::new(path)
}
pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b
}

fn executable() -> Option<PathBuf> {
    let path = env::var_os("CLOSURE_CODEX_EXE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/lib/chatgpt/ChatGPT"));
    path.is_absolute()
        .then(|| path.canonicalize().ok())
        .flatten()
}

pub fn codex_window(path: &Path) -> bool {
    executable().as_deref() == Some(path)
}

fn opencode_cmdline(cmdline: &[u8]) -> bool {
    cmdline.split(|byte| *byte == 0).any(|arg| {
        arg.ends_with(b"/opencode-desktop/app.asar")
            || arg.ends_with(b"/opencode-desktop/resources/app.asar")
            || arg.ends_with(b"/opencode/resources/app.asar")
    })
}

fn opencode_window(pid: u32) -> bool {
    fs::read(format!("/proc/{pid}/cmdline"))
        .ok()
        .is_some_and(|cmdline| opencode_cmdline(&cmdline))
}

fn opencode_running() -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_name().to_string_lossy().parse::<u32>().is_ok()
            && fs::read(entry.path().join("cmdline"))
                .is_ok_and(|cmdline| opencode_cmdline(&cmdline))
    })
}

fn opencode_executable() -> Option<PathBuf> {
    let path = env::var_os("CLOSURE_OPENCODE_EXE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/bin/opencode-desktop"));
    path.is_absolute()
        .then(|| path.canonicalize().ok())
        .flatten()
}

// Match the loopback socket inode to an open descriptor of the expected executable.
pub fn owns_listener(port: u16, application: &Path) -> bool {
    let Ok(table) = fs::read_to_string("/proc/net/tcp") else {
        return false;
    };
    let address = format!("0100007F:{port:04X}");
    let mut sockets = table.lines().filter_map(|line| {
        let parts: Vec<_> = line.split_whitespace().collect();
        let inode = parts.get(9)?;
        (parts.get(1)? == &address && parts.get(3)? == &"0A").then(|| format!("socket:[{inode}]"))
    });
    let Some(socket) = sockets.next() else {
        return false;
    };
    if sockets.next().is_some() {
        return false;
    }
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            return false;
        }
        let process = entry.path();
        fs::read_link(process.join("exe")).as_deref().ok() == Some(application)
            && fs::read_dir(process.join("fd")).is_ok_and(|fds| {
                fds.flatten()
                    .any(|fd| fs::read_link(fd.path()).is_ok_and(|link| link == Path::new(&socket)))
            })
    })
}

pub fn foreground_bounds(settings: Settings, _: &Installs) -> Option<(i32, i32, u32, u32)> {
    let opencode_allowed = settings.opencode_linked;
    let codex_allowed = !opencode_allowed && (!settings.linked() || settings.codex_linked);
    if settings.linked() && !codex_allowed && !opencode_allowed {
        return None;
    }
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    let property = |window, name: &[u8]| {
        let atom = conn.intern_atom(true, name).ok()?.reply().ok()?.atom;
        let reply = conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let value = reply.value32()?.next();
        value
    };
    let window = property(root, b"_NET_ACTIVE_WINDOW")?;
    let pid = property(window, b"_NET_WM_PID")?;
    let codex = codex_allowed
        && fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .is_some_and(|path| codex_window(&path));
    let opencode = opencode_allowed && opencode_window(pid);
    if !codex && !opencode {
        return None;
    }
    let size = conn.get_geometry(window).ok()?.reply().ok()?;
    let pos = conn
        .translate_coordinates(window, root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    Some((
        pos.dst_x.into(),
        pos.dst_y.into(),
        size.width.into(),
        size.height.into(),
    ))
}

pub struct Overlay {
    conn: x11rb::rust_connection::RustConnection,
    id: u32,
    webview: tauri::WebviewWindow,
    preview: std::sync::Mutex<Option<crate::preview::Preview>>,
    status: std::sync::Mutex<Option<crate::preview::Preview>>,
}

impl Overlay {
    pub fn new(window: &tauri::WebviewWindow) -> Result<Self, Box<dyn std::error::Error>> {
        let id = match window.window_handle()?.as_raw() {
            RawWindowHandle::Xlib(h) => h.window as u32,
            RawWindowHandle::Xcb(h) => h.window.get(),
            _ => return Err("X11 required".into()),
        };
        let (conn, _) = x11rb::connect(None)?;
        let overlay = Self {
            conn,
            id,
            webview: window.clone(),
            preview: Default::default(),
            status: Default::default(),
        };
        overlay.tray_only()?;
        overlay.clip(vec![], 0)?;
        Ok(overlay)
    }

    pub fn tray_only(&self) -> Result<(), Box<dyn std::error::Error>> {
        use x11rb::{protocol::xproto::PropMode, wrapper::ConnectionExt as _};
        let atom = |name: &[u8]| -> Result<_, Box<dyn std::error::Error>> {
            Ok(self.conn.intern_atom(false, name)?.reply()?.atom)
        };
        let property = atom(b"_NET_WM_STATE")?;
        let reply = self
            .conn
            .get_property(false, self.id, property, AtomEnum::ATOM, 0, 128)?
            .reply()?;
        let mut states: Vec<u32> = reply.value32().into_iter().flatten().collect();
        for flag in [
            atom(b"_NET_WM_STATE_SKIP_TASKBAR")?,
            atom(b"_NET_WM_STATE_SKIP_PAGER")?,
        ] {
            if !states.contains(&flag) {
                states.push(flag);
            }
        }
        self.conn
            .change_property32(
                PropMode::REPLACE,
                self.id,
                property,
                AtomEnum::ATOM,
                &states,
            )?
            .check()?;
        self.conn
            .change_property32(
                PropMode::REPLACE,
                self.id,
                atom(b"_NET_WM_WINDOW_TYPE")?,
                AtomEnum::ATOM,
                &[atom(b"_NET_WM_WINDOW_TYPE_UTILITY")?],
            )?
            .check()?;
        Ok(())
    }

    pub fn skips_taskbar(&self) -> Result<bool, Box<dyn std::error::Error>> {
        let state = self
            .conn
            .intern_atom(false, b"_NET_WM_STATE")?
            .reply()?
            .atom;
        let skip = self
            .conn
            .intern_atom(false, b"_NET_WM_STATE_SKIP_TASKBAR")?
            .reply()?
            .atom;
        let reply = self
            .conn
            .get_property(false, self.id, state, AtomEnum::ATOM, 0, 128)?
            .reply()?;
        let skipped = reply
            .value32()
            .into_iter()
            .flatten()
            .any(|flag| flag == skip);
        Ok(skipped)
    }

    pub fn clear_pet(&self) {
        self.preview.lock().unwrap().take();
        self.status.lock().unwrap().take();
    }

    pub fn status(&self, bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
        let mut status = self.status.lock().unwrap();
        if bytes.is_empty() || !self.webview.is_visible()? {
            status.take();
        } else if bytes.len() == 8 {
            status
                .as_mut()
                .ok_or("Missing status frame")?
                .place(bytes)?;
        } else if bytes.len() >= 16 {
            if let Some(frame) = status.as_mut().filter(|p| p.matches_size(bytes)) {
                frame.place(bytes)?;
                frame.paint(&bytes[16..])?;
            } else {
                *status = Some(crate::preview::Preview::create(self.id, bytes, None)?);
            }
        } else {
            return Err("Invalid status packet".into());
        }
        Ok(())
    }

    pub fn drag(&self, bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
        if !self.webview.is_visible()? {
            self.clear_pet();
            return Ok(());
        }
        if bytes.len() == 8 {
            if let Some(preview) = self.preview.lock().unwrap().as_mut() {
                let x = i32::from_le_bytes(bytes[..4].try_into()?);
                let y = i32::from_le_bytes(bytes[4..].try_into()?);
                preview.move_to(x, y)?;
            }
        } else if bytes.len() >= 16 {
            if let Some(preview) = self
                .preview
                .lock()
                .unwrap()
                .as_mut()
                .filter(|p| p.matches_size(bytes))
            {
                preview.place(bytes)?;
                return preview.paint(&bytes[16..]);
            }
            // GTK finishes mapping asynchronously and can clear _NET_WM_STATE
            // even after show() returns. Check again on the first visible frame.
            if !self.skips_taskbar()? {
                self.tray_only()?;
                self.webview.set_skip_taskbar(true)?;
            }
            let preview =
                crate::preview::Preview::create(self.id, bytes, Some(self.webview.clone()))?;
            *self.preview.lock().unwrap() = Some(preview);
        } else {
            return Err("Invalid preview packet".into());
        }
        Ok(())
    }

    pub fn inspect_preview(
        &self,
    ) -> Result<Option<(i32, u32, u64, Option<u8>)>, Box<dyn std::error::Error>> {
        let alpha = self
            .status
            .lock()
            .unwrap()
            .as_ref()
            .map(crate::preview::Preview::sample_alpha)
            .transpose()?;
        self.preview
            .lock()
            .unwrap()
            .as_ref()
            .map(crate::preview::Preview::inspect)
            .transpose()
            .map(|frame| frame.map(|(x, window, hash)| (x, window, hash, alpha)))
    }

    pub fn clip(
        &self,
        spans: Vec<(i16, i16, u16, u16)>,
        interactive: usize,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use shape::ConnectionExt;
        use x11rb::protocol::xproto::{ClipOrdering, Rectangle};
        if spans.len() > 32000 || interactive > spans.len() {
            return Err("Invalid overlay shape".into());
        }
        let rects: Vec<_> = spans
            .into_iter()
            .map(|(x, y, width, height)| Rectangle {
                x,
                y,
                width,
                height,
            })
            .collect();
        let input = self.conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            self.id,
            0,
            0,
            &rects[..interactive],
        )?;
        self.conn
            .shape_rectangles(
                shape::SO::SET,
                shape::SK::BOUNDING,
                ClipOrdering::UNSORTED,
                self.id,
                0,
                0,
                &rects,
            )?
            .check()?;
        input.check()?;
        Ok(())
    }

    pub fn passing_through(&self, (x, y): (i32, i32)) -> Result<bool, Box<dyn std::error::Error>> {
        use shape::ConnectionExt;
        if let Some(pet) = self.preview.lock().unwrap().as_ref() {
            if pet.contains(x, y)? {
                return Ok(false);
            }
        }
        for kind in [shape::SK::BOUNDING, shape::SK::INPUT] {
            let reply = self.conn.shape_get_rectangles(self.id, kind)?.reply()?;
            if !reply.rectangles.iter().any(|r| {
                (0..i32::from(r.width)).contains(&(x - i32::from(r.x)))
                    && (0..i32::from(r.height)).contains(&(y - i32::from(r.y)))
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn endpoint(profile: &Path, exe: &Path) -> Option<(u16, String)> {
    let active = fs::read_to_string(profile.join("DevToolsActivePort")).ok()?;
    let mut lines = active.lines();
    let port = lines.next()?.parse().ok()?;
    if port < 1024 || !owns_listener(port, exe) {
        return None;
    }
    let version = workbuddy::api(port, "version")?;
    let browser =
        workbuddy::socket_url(&version["webSocketDebuggerUrl"], port, "/devtools/browser/")?;
    (browser.path() == lines.next()?).then(|| (port, browser.to_string()))
}

fn detached(command: &mut Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn chatgpt(exe: &Path, profile: &Path, home: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .arg(format!("--user-data-dir={}", profile.display()))
        .args([
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "--ozone-platform=x11",
        ])
        .env("CODEX_HOME", home);
    command
}

fn codex_home() -> Option<PathBuf> {
    env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".codex")))
}

pub fn desktop_instance() -> Option<(u32, PathBuf, PathBuf)> {
    let config = xdg("XDG_CONFIG_HOME", ".config");
    let exe = executable()?;
    for name in ["Codex", "ChatGPT"] {
        let Ok(lock) = fs::read_link(config.join(name).join("SingletonLock")) else {
            continue;
        };
        let Some(pid) = lock
            .to_str()
            .and_then(|s| s.rsplit_once('-'))
            .and_then(|(_, pid)| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if fs::read_link(format!("/proc/{pid}/exe")).ok().as_ref() == Some(&exe) {
            return Some((pid, exe, codex_home()?));
        }
    }
    None
}

pub fn launch_codex(local: &Path, theme: bool) -> Result<(), String> {
    if desktop_instance().is_some() {
        return Ok(());
    }
    let home = codex_home().ok_or("找不到 Codex 配置目录")?;
    launch(local, &home, theme).map_err(|e| format!("Codex 启动失败（{e}）"))
}

pub fn launch_opencode() -> Result<(), String> {
    if opencode_running() {
        return Ok(());
    }
    let exe = opencode_executable()
        .ok_or("找不到 OpenCode 桌面版，请安装 OpenCode 或设置 CLOSURE_OPENCODE_EXE")?;
    detached(Command::new(exe).arg("--ozone-platform=x11"))
        .map_err(|e| format!("OpenCode 启动失败（{e}）"))
}

fn launch(local: &Path, home: &Path, theme: bool) -> io::Result<()> {
    let exe =
        executable().ok_or_else(|| io::Error::other("找不到 ChatGPT，请设置 CLOSURE_CODEX_EXE"))?;
    let root = local.join("ClosureCodexTheme");
    let profile = root.join("profile");
    fs::create_dir_all(&profile)?;
    if endpoint(&profile, &exe).is_none() {
        detached(&mut chatgpt(&exe, &profile, home))?;
    }
    let (port, browser) = (0..80)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(150));
            endpoint(&profile, &exe)
        })
        .ok_or_else(|| io::Error::other("未找到 ChatGPT 的本地调试端口"))?;
    let state = root.join("injector-state.json");
    let control = root.join("injector-control.json");
    let status = || crate::settings::read_json::<Value>(&state, 65536).unwrap_or_default();
    let running = || {
        let s = status();
        s["running"] == true
            && s["port"] == port
            && s["injectorPid"]
                .as_u64()
                .is_some_and(|pid| Path::new(&format!("/proc/{pid}")).exists())
    };
    let active = running();
    if active && !theme {
        write_json(&control, &json!({"stop":browser}))?;
    } else if !active && theme {
        write_json(&control, &json!({}))?;
        let dir = local.join("ClosureCompanionTauri/themes");
        launch::install_theme_files(&dir)?;
        let node = exe.with_file_name("resources").join("node");
        detached(
            Command::new(if node.is_file() { node } else { "node".into() })
                .env_remove("NODE_OPTIONS")
                .arg(dir.join("codex/attach.cjs"))
                .arg("--port")
                .arg(port.to_string())
                .arg("--browser")
                .arg(&browser)
                .arg("--state")
                .arg(&state)
                .arg("--control")
                .arg(&control),
        )?;
    }
    for _ in 0..50 {
        if running() == theme {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if running() != theme {
        return Err(io::Error::other("主题助手未响应，请检查 Node.js 版本"));
    }
    write_json(
        &root.join("session.json"),
        &json!({"running":true,"executable":exe,"port":port,"browser":browser,"codexHome":home}),
    )
}

#[test]
fn opencode_window_detection_checks_the_desktop_asar_argument() {
    assert!(opencode_cmdline(
        b"/usr/lib/electron44/electron\0/usr/lib/opencode-desktop/app.asar\0"
    ));
    assert!(opencode_cmdline(
        b"/opt/opencode/electron\0/opt/opencode-desktop/resources/app.asar\0"
    ));
    assert!(!opencode_cmdline(
        b"/usr/lib/electron44/electron\0/usr/lib/other/app.asar\0"
    ));
    assert!(!opencode_cmdline(b"/usr/bin/opencode\0serve\0--service\0"));
}

#[test]
#[ignore = "opens a temporary ChatGPT desktop instance on X11"]
fn codex_desktop_smoke() {
    struct Client(std::process::Child);
    impl Drop for Client {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path();
    let root = local.join("ClosureCodexTheme");
    let profile = root.join("profile");
    fs::create_dir_all(&profile).unwrap();
    let exe = executable().unwrap();
    let _client = Client(
        chatgpt(&exe, &profile, &local.join(".codex"))
            .env("HOME", local)
            .env("XDG_CONFIG_HOME", local.join(".config"))
            .env("XDG_DATA_HOME", local.join("data"))
            .env("XDG_CACHE_HOME", local.join("cache"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    fn wait(mut condition: impl FnMut() -> bool) -> bool {
        (0..60).any(|_| {
            thread::sleep(Duration::from_millis(250));
            condition()
        })
    }
    assert!(wait(|| endpoint(&profile, &exe).is_some()));
    launch(local, &local.join(".codex"), true).unwrap();
    let mut codex = crate::codex::Codex::default();
    assert!(
        wait(|| codex.tick(local).connected && codex.using_renderer()),
        "Codex observer did not connect"
    );
    assert!(
        wait(|| {
            let state =
                crate::settings::read_json::<Value>(&root.join("injector-state.json"), 65536)
                    .unwrap_or_default();
            state["targets"][0]["installed"] == true
        }),
        "theme was not installed"
    );
    codex.stop();
    launch(local, &local.join(".codex"), false).unwrap();
}
