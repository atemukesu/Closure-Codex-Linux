#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod antigravity;
mod audio;
mod codex;
mod cursor;
#[cfg(target_os = "linux")]
mod desktop;
mod install;
mod launch;
mod linked;
#[cfg(target_os = "linux")]
mod opencode;
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
mod platform;
#[cfg(target_os = "linux")]
mod preview;
mod settings;
#[cfg(test)]
mod tests;
mod workbuddy;

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    thread,
    time::Duration,
};

use cursor::{Cursor, Sample};
use install::{Installs, Product};
use linked::{Host, Hub};
use serde_json::{json, Value};
use settings::Runtime;
use tauri::{
    ipc::Channel, AppHandle, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};

struct Options {
    smoke: bool,
    canvas: bool,
    profile: PathBuf,
}

#[derive(Default)]
struct Ready(AtomicBool);

#[derive(Default)]
struct TrayReveal(AtomicBool);

fn show_pet(window: &WebviewWindow) -> tauri::Result<()> {
    window.show()?;
    #[cfg(target_os = "linux")]
    {
        // GTK can replace the initial state on map. Restore the hints and
        // also notify the window manager about the now mapped window.
        window
            .state::<platform::Overlay>()
            .tray_only()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        window.set_skip_taskbar(true)?;
    }
    Ok(())
}

fn hide_pet(window: &WebviewWindow) -> tauri::Result<()> {
    window.hide()?;
    #[cfg(target_os = "linux")]
    window.state::<platform::Overlay>().clear_pet();
    Ok(())
}

fn reveal_pet(app: &AppHandle) {
    let Some(window) = app.get_webview_window("pet") else {
        return;
    };
    app.state::<TrayReveal>().0.store(true, Ordering::Release);
    if let Ok(Some(monitor)) = window
        .cursor_position()
        .and_then(|point| window.monitor_from_point(point.x, point.y))
    {
        let _ = window.set_position(monitor.work_area().position);
        let _ = window.set_size(monitor.work_area().size);
    }
    if app.state::<Ready>().0.load(Ordering::Acquire) {
        let _ = show_pet(&window);
    }
}

fn tray_action(app: &AppHandle, id: &str) {
    match id {
        "show-pet" => reveal_pet(app),
        "quit-pet" => quit(app.clone()),
        _ => {}
    }
}

fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    use tauri::{
        menu::{Menu, MenuItem},
        tray::TrayIconBuilder,
    };
    let show = MenuItem::with_id(app, "show-pet", "显示桌宠", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit-pet", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut tray = TrayIconBuilder::with_id("pet")
        .tooltip("可露希尔 · 桌宠")
        .menu(&menu)
        .on_menu_event(|app, event| tray_action(app, event.id.as_ref()));
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

#[tauri::command]
fn frontend_ready(
    window: WebviewWindow,
    ready: State<'_, Ready>,
    runtime: State<'_, Runtime>,
) -> Result<(), String> {
    #[cfg(windows)]
    window
        .set_ignore_cursor_events(true)
        .map_err(|error| error.to_string())?;
    ready.0.store(true, Ordering::Release);
    if runtime.test || runtime.get().show_outside_codex {
        show_pet(&window).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn start_cursor(window: WebviewWindow, cursor: State<'_, Cursor>, channel: Channel<Sample>) {
    cursor.start(window, channel);
}

fn settings_value(runtime: &Runtime, hub: &Hub) -> Value {
    let settings = runtime.get();
    let mut value = json!(settings);
    value["startupError"] = json!(*runtime.startup_error.lock().unwrap());
    value["integrations"] = hub.status(settings);
    value
}

#[tauri::command]
fn runtime_settings(runtime: State<'_, Runtime>, hub: State<'_, Hub>) -> Value {
    settings_value(&runtime, &hub)
}

#[tauri::command]
fn set_runtime_setting(
    runtime: State<'_, Runtime>,
    hub: State<'_, Hub>,
    key: String,
    enabled: bool,
) -> Value {
    match runtime.set(&key, enabled) {
        Ok(_) => {
            let mut value = settings_value(&runtime, &hub);
            value["ok"] = json!(true);
            value
        }
        Err(error) => {
            eprintln!("Closure runtime setting: {error}");
            json!({"ok":false,"error":"设置未保存，请重试。"})
        }
    }
}

#[tauri::command]
fn linked_state(runtime: State<'_, Runtime>, hub: State<'_, Hub>) -> Value {
    hub.snapshot(runtime.get())
}

#[derive(Default)]
struct LaunchLock(tokio::sync::Mutex<()>);

#[tauri::command]
async fn launch_agent(agent: launch::Agent, app: AppHandle) -> Result<Value, String> {
    let lock = app.state::<LaunchLock>();
    let _guard = lock
        .0
        .try_lock()
        .map_err(|_| "正在启动联动应用，请稍候。")?;
    let runtime = app.state::<Runtime>();
    let theme_enabled = runtime.get().theme_enabled;
    if !runtime.test {
        let launcher = app.clone();
        #[cfg(target_os = "linux")]
        let owner = 0;
        #[cfg(windows)]
        let owner = app
            .get_webview_window("pet")
            .and_then(|w| w.hwnd().ok())
            .map_or(0, |hwnd| hwnd.0 as isize);
        tauri::async_runtime::spawn_blocking(move || {
            agent.open(&launcher.state::<Installs>(), theme_enabled, owner)
        })
        .await
        .map_err(|_| "启动应用时发生错误。")??;
    }
    runtime
        .set(agent.setting(), true)
        .map_err(|_| "应用已启动，联动设置未保存。")?;
    let mut result = settings_value(&runtime, &app.state::<Hub>());
    result["ok"] = json!(true);
    Ok(result)
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn smoke_preview(
    overlay: State<'_, platform::Overlay>,
    options: State<'_, Options>,
) -> Result<Option<(i32, u32, u64, Option<u8>)>, String> {
    if !options.smoke {
        return Err("Window inspection requires smoke mode.".into());
    }
    overlay.inspect_preview().map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn drag_preview(
    overlay: State<'_, platform::Overlay>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => overlay.drag(bytes).map_err(|e| e.to_string()),
        _ => Err("expected drag bitmap".into()),
    }
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn status_preview(
    overlay: State<'_, platform::Overlay>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => overlay.status(bytes).map_err(|e| e.to_string()),
        _ => Err("expected status bitmap".into()),
    }
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn clip_overlay(
    overlay: State<'_, platform::Overlay>,
    spans: Vec<(i16, i16, u16, u16)>,
    interactive: usize,
) -> Result<(), String> {
    overlay.clip(spans, interactive).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn smoke_cursor_passthrough(
    overlay: State<'_, platform::Overlay>,
    point: (i32, i32),
    options: State<'_, Options>,
) -> Result<bool, String> {
    if !options.smoke {
        return Err("Window inspection requires smoke mode.".into());
    }
    overlay.passing_through(point).map_err(|e| e.to_string())
}

#[cfg(windows)]
#[tauri::command]
fn smoke_cursor_passthrough(
    window: WebviewWindow,
    options: State<'_, Options>,
) -> Result<bool, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TRANSPARENT,
    };

    if !options.smoke {
        return Err("Window inspection requires smoke mode.".into());
    }
    let handle = window.hwnd().map_err(|error| error.to_string())?;
    // The HWND belongs to the live Tauri window supplied by this command.
    let style = unsafe { GetWindowLongPtrW(handle.0, GWL_EXSTYLE) };
    Ok(style & WS_EX_TRANSPARENT as isize != 0)
}

#[tauri::command]
fn frontend_failed(app: AppHandle, message: String) {
    eprintln!("桌宠前端启动失败：{message}");
    app.exit(1);
}

#[tauri::command]
fn smoke_result(app: AppHandle, options: State<'_, Options>, message: Option<String>) {
    if options.smoke {
        if let Some(message) = message {
            eprintln!("{message}");
            app.exit(1);
        } else {
            let window = app.get_webview_window("pet").unwrap();
            if app.tray_by_id("pet").is_none() || hide_pet(&window).is_err() {
                eprintln!("Could not prepare hidden pet for the tray test");
                app.exit(1);
                return;
            }
            tray_action(&app, "show-pet");
            if !window.is_visible().unwrap_or(false)
                || !app.state::<TrayReveal>().0.load(Ordering::Acquire)
            {
                eprintln!("Tray did not reveal the hidden pet");
                app.exit(1);
                return;
            }
            #[cfg(target_os = "linux")]
            if !app
                .state::<platform::Overlay>()
                .skips_taskbar()
                .unwrap_or(false)
            {
                eprintln!("Tray reveal lost skip-taskbar state");
                app.exit(1);
                return;
            }
            println!("Tauri companion smoke passed");
            tray_action(&app, "quit-pet");
        }
    }
}

#[tauri::command]
fn quit(app: AppHandle) {
    // Let the current IPC response and any pending X11 layout changes finish
    // before CEF starts destroying its native child window.
    thread::spawn(move || {
        if let Some(window) = app.get_webview_window("pet") {
            let _ = hide_pet(&window);
        }
        thread::sleep(Duration::from_millis(150));
        app.exit(0);
    });
}

fn create_window(app: &AppHandle, options: &Options) -> tauri::Result<()> {
    use tauri_runtime_cef::WebviewWindowBuilderCefExt;
    let smoke = options.smoke;
    let runtime = app.state::<Runtime>();
    let mut page = format!("index.html?codexLinked={}", runtime.get().linked());
    #[cfg(target_os = "linux")]
    page.push_str("&linux=1");
    if options.smoke {
        page.push_str("&smoke=1");
    }
    if options.canvas {
        page.push_str("&canvas=1");
    }
    let window = WebviewWindowBuilder::new(app, "pet", WebviewUrl::App(PathBuf::from(page)))
        .title("可露希尔 · 桌宠")
        .visible(false)
        .focused(false)
        .focusable(false)
        .decorations(false)
        .shadow(false)
        .resizable(cfg!(target_os = "linux"))
        .skip_taskbar(true)
        .always_on_top(true)
        .transparent(true)
        .use_https_scheme(true)
        .on_web_resource_request(|request, response| {
            // CEF injects the IPC bootstrap into responses inferred as HTML.
            use tauri::http::header::{HeaderValue, CONTENT_TYPE};
            let mime = match request.uri().path() {
                path if path.ends_with(".atlas") => "text/plain",
                "/dsh-closure/config" => "application/json",
                _ => return,
            };
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static(mime));
        })
        .on_console_message(move |msg| {
            if smoke {
                eprintln!("CEF {}:{} {}", msg.source, msg.line, msg.message);
            }
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_navigation(|url| url.scheme() == "https" && url.host_str() == Some("tauri.localhost"))
        .build()?;

    #[cfg(target_os = "linux")]
    app.manage(platform::Overlay::new(&window).map_err(|e| std::io::Error::other(e.to_string()))?);

    if options.smoke {
        window.set_position(PhysicalPosition::new(-30_000, -30_000))?;
        window.set_size(PhysicalSize::new(900, 620))?;
    } else if let Some(monitor) = window
        .cursor_position()
        .ok()
        .and_then(|point| window.monitor_from_point(point.x, point.y).ok().flatten())
        .or(window.primary_monitor()?)
    {
        let area = monitor.work_area();
        window.set_position(area.position)?;
        window.set_size(area.size)?;
    }
    let watchdog = window.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(Duration::from_secs(25));
        let testing = watchdog.app_handle().state::<Options>().smoke;
        if testing
            || !watchdog
                .app_handle()
                .state::<Ready>()
                .0
                .load(Ordering::Acquire)
        {
            eprintln!("桌宠启动或冒烟测试超时。");
            watchdog.app_handle().exit(1);
        }
    });
    Ok(())
}

fn start_runtime(app: &AppHandle, local: &Path) {
    let codex_app = app.clone();
    let codex_local = local.to_path_buf();
    thread::spawn(move || {
        let mut codex = codex::Codex::default();
        let mut enabled = false;
        loop {
            let needed = codex_app.state::<Runtime>().get().codex_linked;
            if needed {
                codex_app.state::<Hub>().set(0, codex.tick(&codex_local));
            } else if enabled {
                codex.stop();
                codex_app.state::<Hub>().set(0, Host::default());
            }
            enabled = needed;
            thread::sleep(Duration::from_secs(1));
        }
    });
    #[cfg(target_os = "linux")]
    {
        let opencode_app = app.clone();
        let opencode_local = local.to_path_buf();
        thread::spawn(move || {
            let mut opencode = opencode::Opencode::default();
            let mut enabled = false;
            loop {
                let needed = opencode_app.state::<Runtime>().get().opencode_linked;
                if needed {
                    let host = opencode.tick(&opencode_local);
                    opencode_app.state::<Hub>().set(linked::OPENCODE, host);
                } else if enabled {
                    opencode = opencode::Opencode::default();
                    opencode_app
                        .state::<Hub>()
                        .set(linked::OPENCODE, Host::default());
                }
                enabled = needed;
                thread::sleep(Duration::from_secs(1));
            }
        });
    }
    if cfg!(windows) {
        start_other_integrations(app, local);
    }
    track_window(app);
}

fn start_other_integrations(app: &AppHandle, local: &Path) {
    let dsh_app = app.clone();
    let dsh_local = local.to_path_buf();
    thread::spawn(move || {
        let mut enabled = false;
        loop {
            let needed = dsh_app.state::<Runtime>().get().dsh_linked;
            if needed || enabled {
                dsh_app
                    .state::<Hub>()
                    .set(1, linked::dsh(&dsh_local, needed));
            }
            enabled = needed;
            thread::sleep(Duration::from_secs(1));
        }
    });
    let work_app = app.clone();
    let work_local = local.to_path_buf();
    thread::spawn(move || {
        let mut worker = workbuddy::WorkBuddy::default();
        let mut previous: Option<PathBuf> = None;
        loop {
            let needed = work_app.state::<Runtime>().get().workbuddy_linked;
            let launcher = needed
                .then(|| work_app.state::<Installs>().get(Product::WorkBuddy))
                .flatten();
            if previous != launcher {
                if let Some(old) = previous.take() {
                    worker.stop(&old);
                    work_app.state::<Hub>().set(2, Host::default());
                }
                previous = launcher;
            }
            if let Some(exe) = &previous {
                work_app
                    .state::<Hub>()
                    .set(2, worker.tick(&work_local, exe));
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    let antigravity_account = std::sync::Arc::new(Mutex::new(Value::Null));
    let antigravity_quota = antigravity_account.clone();
    let antigravity_app = app.clone();
    let antigravity_local = local.to_path_buf();
    if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
        let quota_roaming = roaming.clone();
        thread::spawn(move || {
            let mut next = std::time::Instant::now();
            loop {
                let enabled = antigravity_app.state::<Runtime>().get().antigravity_linked;
                if !enabled {
                    *antigravity_quota.lock().unwrap() = Value::Null;
                    next = std::time::Instant::now();
                } else if std::time::Instant::now() >= next {
                    let account = antigravity::account(&antigravity_local, &quota_roaming);
                    next = std::time::Instant::now()
                        + Duration::from_secs(if account.is_some() { 15 } else { 5 });
                    *antigravity_quota.lock().unwrap() = account.unwrap_or_default();
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
        let antigravity_app = app.clone();
        let antigravity_local = local.to_path_buf();
        thread::spawn(move || {
            let mut tasks = antigravity::Tasks::default();
            let mut watching = false;
            loop {
                let enabled = antigravity_app.state::<Runtime>().get().antigravity_linked;
                let hub = antigravity_app.state::<Hub>();
                if enabled {
                    let account = antigravity_account.lock().unwrap().clone();
                    hub.set(
                        linked::ANTIGRAVITY,
                        tasks.tick(&antigravity_local, &roaming, account),
                    );
                } else if watching {
                    tasks.stop();
                    hub.set(linked::ANTIGRAVITY, Host::default());
                }
                watching = enabled;
                thread::sleep(Duration::from_millis(750));
            }
        });
    }
}

fn track_window(app: &AppHandle) {
    let window = app.get_webview_window("pet").unwrap();
    thread::spawn(move || {
        let mut last = None;
        while let Ok(visible) = window.is_visible() {
            let ready = window.state::<Ready>().0.load(Ordering::Acquire);
            let settings = window.state::<Runtime>().get();
            if ready {
                let reveal = window.state::<TrayReveal>();
                let foreground = if settings.show_outside_codex {
                    None
                } else {
                    platform::foreground_bounds(settings, &window.state::<Installs>())
                };
                if settings.show_outside_codex || foreground.is_some() {
                    reveal.0.store(false, Ordering::Release);
                }
                let target = if settings.show_outside_codex || reveal.0.load(Ordering::Acquire) {
                    window.current_monitor().ok().flatten().map(|monitor| {
                        let area = monitor.work_area();
                        (
                            area.position.x,
                            area.position.y,
                            area.size.width,
                            area.size.height,
                        )
                    })
                } else {
                    foreground
                };
                if let Some((x, y, width, height)) = target {
                    if target != last {
                        let _ = window.set_position(PhysicalPosition::new(x, y));
                        let _ = window.set_size(PhysicalSize::new(width, height));
                    }
                    if !visible {
                        let _ = show_pet(&window);
                    }
                } else if visible {
                    let _ = hide_pet(&window);
                }
                last = target;
            }
            thread::sleep(Duration::from_millis(if settings.show_outside_codex {
                350
            } else {
                75
            }));
        }
    });
}

#[tauri_runtime_cef::cef_entry_point]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let argument = |flag: &str| {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| PathBuf::from(&pair[1]))
    };
    #[cfg(target_os = "linux")]
    let local = platform::data_home();
    #[cfg(windows)]
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(windows)]
    if !has("--smoke") && !has("--worker") {
        let result = platform::supervise(&args);
        if matches!(result, Ok(1)) {
            platform::show_error("桌宠多次异常退出。请确认系统已安装 CEF 运行库。");
        }
        platform::finish(result);
    }
    let options = Options {
        smoke: has("--smoke"),
        canvas: has("--canvas"),
        profile: argument("--profile")
            .map(|p| std::path::absolute(p).expect("resolve profile directory"))
            .unwrap_or_else(|| {
                if has("--smoke") {
                    std::env::temp_dir()
                        .join(format!("closure-tauri-runtime-{}", std::process::id()))
                } else {
                    local.join("ClosureCompanionTauri")
                }
            }),
    };
    let mut builder = tauri::Builder::default().runtime(
        tauri_runtime_cef::Cef::default().root_cache_path(options.profile.join("webview")),
    );
    if !options.smoke {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            reveal_pet(app)
        }));
    }
    let app = builder
        .manage(Cursor::default())
        .manage(Hub::default())
        .manage(Ready::default())
        .manage(TrayReveal::default())
        .manage(Installs::new(&local))
        .manage(LaunchLock::default())
        .manage(options)
        .setup(move |app| {
            let options = app.state::<Options>();
            let runtime = Runtime::load(&options.profile, options.smoke);
            match runtime {
                Ok(runtime) => app.manage(runtime),
                Err(error) => {
                    if options.smoke {
                        eprintln!("Closure profile: {error}");
                    } else {
                        platform::show_error(&format!("桌宠配置读取失败：{error}"));
                    }
                    std::process::exit(2);
                }
            };
            app.manage(audio::Audio::start(app.handle().clone()));
            create_window(app.handle(), &options)?;
            create_tray(app.handle())?;
            if !options.smoke {
                start_runtime(app.handle(), &local);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            frontend_ready,
            frontend_failed,
            start_cursor,
            cursor::cursor_result,
            runtime_settings,
            set_runtime_setting,
            linked_state,
            launch_agent,
            audio::play_sound,
            audio::play_voice,
            audio::stop_voice,
            audio::voice_volume,
            smoke_result,
            #[cfg(target_os = "linux")]
            clip_overlay,
            #[cfg(target_os = "linux")]
            drag_preview,
            #[cfg(target_os = "linux")]
            status_preview,
            #[cfg(target_os = "linux")]
            smoke_preview,
            smoke_cursor_passthrough,
            quit,
        ])
        .build(tauri::generate_context!())
        .expect("launch the Closure companion with CEF");
    // CEF may return zero even when a command requested a failure exit.
    let status = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0));
    let requested = status.clone();
    let code = app.run_return(move |_, event| {
        if let tauri::RunEvent::ExitRequested {
            code: Some(code), ..
        } = event
        {
            requested.store(code, Ordering::Relaxed);
        }
    });
    std::process::exit(if code == 0 {
        status.load(Ordering::Relaxed)
    } else {
        code
    });
}
