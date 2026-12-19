use std::{net::TcpListener, path::Path, time::Duration};

use serde_json::{json, Value};

use crate::{
    codex,
    linked::{self, now, Host, Hub},
    platform,
    settings::{self, Settings},
};

fn host(instance: &str, id: &str, at: u64, turns: u64) -> Host {
    Host {
        instance: instance.into(),
        connected: true,
        conversations: Some(vec![json!({
            "id": id, "lastActivityAt": at, "turnStartSeq": turns,
            "work": {"active": true, "mode": "thinking"}
        })]),
        account: json!({"source":"official"}),
    }
}

#[test]
fn opencode_is_a_linux_only_fifth_host() {
    assert_eq!(linked::HOSTS.len(), 5);
    assert_eq!(linked::HOSTS[linked::OPENCODE], "opencode");
    let settings = Settings {
        opencode_linked: true,
        ..Default::default()
    };
    assert_eq!(
        linked::enabled(settings, linked::OPENCODE),
        cfg!(target_os = "linux")
    );
    assert_eq!(settings.linked(), cfg!(target_os = "linux"));
    #[cfg(target_os = "linux")]
    {
        let hub = Hub::default();
        hub.set(linked::OPENCODE, host("opencode-1", "chat", now() - 10, 1));
        assert_eq!(hub.status(settings)["opencode"]["status"], "connected");
        let state = hub.snapshot(settings);
        assert_eq!(state["closureCompanion"]["accounts"][0]["host"], "opencode");
        assert_eq!(state["closureCompanion"]["accounts"][0]["name"], "OpenCode");
        assert_eq!(state["closureCompanion"]["quota"], json!([]));
    }
}

#[test]
fn runtime_accepts_opencode_link_setting() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = settings::Runtime::load(directory.path(), true).unwrap();
    assert!(runtime.set("opencodeLinked", true).is_ok());
    assert!(runtime.get().opencode_linked);
    assert!(runtime.set("opencodeLinked", false).is_ok());
    assert!(!runtime.get().opencode_linked);
}

#[cfg(target_os = "linux")]
#[test]
fn runtime_switches_between_codex_and_opencode() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = settings::Runtime::load(directory.path(), true).unwrap();
    assert!(runtime.set("codexLinked", true).is_ok());
    assert!(runtime.get().codex_linked);
    assert!(runtime.set("opencodeLinked", true).is_ok());
    let settings = runtime.get();
    assert!(settings.opencode_linked);
    assert!(!settings.codex_linked);
    assert_eq!(linked::enabled(settings, 0), false);
    assert_eq!(linked::enabled(settings, linked::OPENCODE), true);
    assert!(runtime.set("codexLinked", true).is_ok());
    let settings = runtime.get();
    assert!(settings.codex_linked);
    assert!(!settings.opencode_linked);
    assert_eq!(linked::enabled(settings, 0), true);
    assert_eq!(linked::enabled(settings, linked::OPENCODE), false);
    assert!(runtime.set("codexLinked", false).is_ok());
    let settings = runtime.get();
    assert!(!settings.codex_linked);
    assert!(!settings.opencode_linked);
    assert!(!settings.linked());
}

#[test]
fn newest_conversation_wins_without_replaying_other_events() {
    let settings = Settings {
        codex_linked: true,
        dsh_linked: true,
        ..Default::default()
    };
    let hub = Hub::default();
    let time = now() - 100;
    hub.set(0, host("codex", "first", time, 14));
    hub.set(1, host("dsh", "other", time - 1, 24));
    assert_eq!(hub.snapshot(settings)["turnStartSeq"], 0);
    hub.set(1, host("dsh", "other", time + 2, 25));
    hub.set(0, host("codex", "first", time + 1, 15));
    let value = hub.snapshot(settings);
    assert_eq!(value["turnStartSeq"], 1);
    assert!(value["closureCompanion"]["focusKey"]
        .as_str()
        .unwrap()
        .contains("dsh"));
    hub.set(0, host("codex", "first", time + 3, 15));
    let value = hub.snapshot(settings);
    assert_eq!(value["turnStartSeq"], 1);
    assert!(value["closureCompanion"]["focusKey"]
        .as_str()
        .unwrap()
        .contains("codex"));
    hub.set(1, host("reconnected", "other", time + 4, 80));
    assert_eq!(hub.snapshot(settings)["turnStartSeq"], 1);
}

#[test]
fn tool_totals_ignore_legacy_notice_fields() {
    let settings = Settings {
        codex_linked: true,
        dsh_linked: true,
        ..Default::default()
    };
    let hub = Hub::default();
    let time = now() - 100;
    let set = |index, at, tools| {
        let mut value = host("instance", "conversation", at, 1);
        value.conversations.as_mut().unwrap()[0]["tools"] = tools;
        hub.set(index, value);
    };
    set(0, time, json!({"fail":0,"noticeCount":0}));
    set(1, time - 1, json!({"fail":0}));
    hub.snapshot(settings);
    set(0, time + 1, json!({"fail":2,"noticeCount":0}));
    assert_eq!(hub.snapshot(settings)["tools"], json!({"ok":0,"fail":2}));
    set(
        0,
        time + 1,
        json!({"fail":2,"noticeCount":1,"lastFailName":"exec_command"}),
    );
    assert_eq!(hub.snapshot(settings)["tools"], json!({"ok":0,"fail":2}));
    set(
        1,
        time + 2,
        json!({"ok":1,"fail":1,"lastFailName":"dsh-tool"}),
    );
    let legacy = hub.snapshot(settings);
    assert_eq!(legacy["tools"], json!({"ok":1,"fail":3}));
    assert_eq!(hub.snapshot(settings)["tools"], legacy["tools"]);
}

#[test]
fn dsh_lease_rejects_stale_snapshots_and_reads_wallets() {
    let temp = tempfile::tempdir().unwrap();
    let bridge = temp.path().join("ClosureCompanion/bridges/dsh-cdp");
    let mut value = json!({"version":1,"host":"dsh","instance":"fixture","updatedAt":now(),
        "state":{"tools":{"ok":0,"fail":0},"turnEnd":{"seq":0},"conversations":[]},
        "balance":{"status":"ready","wallets":[{"currency":"CNY","balance":"0.00"},{"currency":"USD","balance":"NaN"}],
            "bonusWallets":[{"currency":"USD","balance":"3.00"}]}});
    settings::write_json(&bridge.join("dsh.json"), &value).unwrap();
    let host = linked::dsh(temp.path(), true);
    assert!(host.connected);
    assert_eq!(
        host.account["wallets"],
        json!([{"currency":"CNY","balance":"0.00"}])
    );
    assert_eq!(host.account["bonusWallets"][0]["balance"], "3.00");
    value["updatedAt"] = json!(now() - 16_000);
    settings::write_json(&bridge.join("dsh.json"), &value).unwrap();
    assert!(!linked::dsh(temp.path(), true).connected);
    linked::dsh(temp.path(), false);
    let request: Value = settings::read_json(&bridge.join("dsh-request.json"), 1024).unwrap();
    assert_eq!(request["enabled"], false);
}

#[test]
fn platform_accepts_only_the_verified_loopback_listener() {
    let local = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = local.local_addr().unwrap().port();
    let exe = std::env::current_exe().unwrap();
    assert!(platform::owns_listener(port, &exe));
    assert!(!platform::owns_listener(
        port,
        Path::new("C:/unrelated.exe")
    ));
    let wildcard = TcpListener::bind(("0.0.0.0", 0)).unwrap();
    assert!(!platform::owns_listener(
        wildcard.local_addr().unwrap().port(),
        &exe
    ));
}

#[test]
#[ignore = "requires CDP-enabled Codex with an active account"]
fn codex_reads_live_account_without_logging_balances() {
    #[cfg(target_os = "linux")]
    let local = platform::data_home();
    #[cfg(windows)]
    let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
    let mut codex = codex::Codex::default();
    let account = (0..25)
        .find_map(|_| {
            let host = codex.tick(&local);
            if host.account["quota"]
                .as_array()
                .is_some_and(|windows| !windows.is_empty())
            {
                return Some(host);
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
            None
        })
        .expect("Codex CDP returned no active official quota windows");
    assert!(account.connected);
    let hub = Hub::default();
    hub.set(0, account);
    let state = hub.snapshot(Settings {
        codex_linked: true,
        ..Settings::default()
    });
    let account = &state["closureCompanion"]["accounts"][0];
    assert_eq!(account["host"], "codex");
    assert!(
        account["quota"]
            .as_array()
            .is_some_and(|windows| !windows.is_empty()),
        "Official Codex quota was lost when building the frontend snapshot"
    );
}

#[test]
#[ignore = "requires DSH to be launched with CDP and the desktop pet to be linked"]
fn dsh_reads_live_account_without_logging_balances() {
    let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
    let dsh = linked::read_dsh(&local.join("ClosureCompanion/bridges/dsh-cdp"), now());
    assert!(
        dsh.connected,
        "DSH did not produce a current bridge snapshot"
    );
    assert!(
        matches!(
            dsh.account["accountStatus"].as_str(),
            Some("ready" | "signed-out")
        ),
        "DSH account service did not finish"
    );
}

#[test]
#[ignore = "requires a signed-in WorkBuddy launched from the pet menu"]
fn workbuddy_credits_reach_the_pet_without_logging_the_amount() {
    let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
    let executable = crate::install::Installs::new(&local)
        .get(crate::install::Product::WorkBuddy)
        .unwrap();
    let mut adapter = crate::workbuddy::WorkBuddy::default();
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    loop {
        let host = adapter.tick(&local, &executable);
        if host.connected && host.account["accountStatus"] == "ready" {
            let hub = Hub::default();
            hub.set(2, host);
            let state = hub.snapshot(Settings {
                workbuddy_linked: true,
                ..Default::default()
            });
            let credits = &state["closureCompanion"]["accounts"][0]["credits"];
            assert!(
                credits["unlimited"] == true
                    || credits["balance"]
                        .as_str()
                        .is_some_and(|s| s.parse::<f64>().is_ok_and(f64::is_finite)),
                "missing official credits"
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "WorkBuddy credits did not arrive (connected={}, status={})",
            host.connected,
            host.account["accountStatus"].as_str().unwrap_or("waiting")
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
#[cfg(windows)]
fn supervisor_distinguishes_quit_from_abnormal_exit() {
    use std::{cell::Cell, os::windows::process::ExitStatusExt, process::ExitStatus};
    let runs = Cell::new(0);
    let code = platform::supervise_with(
        || {
            let prior = runs.get();
            runs.set(prior + 1);
            Ok(ExitStatus::from_raw(u32::from(prior == 0)))
        },
        Duration::ZERO,
    )
    .unwrap();
    assert_eq!((code, runs.get()), (0, 2));
    let runs = Cell::new(0);
    let code = platform::supervise_with(
        || {
            runs.set(runs.get() + 1);
            Ok(ExitStatus::from_raw(1))
        },
        Duration::ZERO,
    )
    .unwrap();
    assert_eq!((code, runs.get()), (1, 4));
}
