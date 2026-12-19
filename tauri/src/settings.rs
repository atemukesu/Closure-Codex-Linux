use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub theme_enabled: bool,
    pub codex_linked: bool,
    pub dsh_linked: bool,
    pub workbuddy_linked: bool,
    pub antigravity_linked: bool,
    pub opencode_linked: bool,
    #[serde(default = "yes")]
    pub show_outside_codex: bool,
    pub start_at_login: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme_enabled: true,
            codex_linked: false,
            dsh_linked: false,
            workbuddy_linked: false,
            antigravity_linked: false,
            opencode_linked: false,
            show_outside_codex: true,
            start_at_login: false,
        }
    }
}

impl Settings {
    fn normalize(&mut self) {
        #[cfg(target_os = "linux")]
        if self.opencode_linked {
            self.codex_linked = false;
        }
    }

    pub fn linked(self) -> bool {
        self.codex_linked
            || self.dsh_linked
            || self.workbuddy_linked
            || self.antigravity_linked
            || (cfg!(target_os = "linux") && self.opencode_linked)
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Profile {
    settings: Settings,
}

pub struct Runtime {
    profile: Mutex<Profile>,
    pathname: PathBuf,
    pub startup_error: Mutex<String>,
    pub test: bool,
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> io::Result<T> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("JSON exceeds limit"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::create_dir_all(folder)?;
    let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut temporary, value)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

impl Runtime {
    pub fn load(directory: &Path, test: bool) -> io::Result<Self> {
        let pathname = directory.join("profile.json");
        let mut notices = Vec::new();
        let mut profile = match read_json::<Profile>(&pathname, 1024 * 1024) {
            Ok(profile) => profile,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut profile = Profile::default();
                profile.settings.codex_linked = cfg!(target_os = "linux") && !test;
                write_json(&pathname, &profile)?;
                profile
            }
            // An unreadable profile must never keep the pet from starting.
            Err(_) => {
                notices.push("设置文件无法读取，已使用默认设置。");
                Profile::default()
            }
        };
        profile.settings.normalize();
        if !test && super::platform::set_startup(profile.settings.start_at_login).is_err() {
            notices.push("开机自启设置未生效，请在菜单中重试。");
        }
        Ok(Self {
            profile: Mutex::new(profile),
            pathname,
            startup_error: Mutex::new(notices.join(" ")),
            test,
        })
    }

    pub fn get(&self) -> Settings {
        self.profile.lock().unwrap().settings
    }

    pub fn set(&self, key: &str, enabled: bool) -> io::Result<Settings> {
        let mut profile = self.profile.lock().unwrap();
        let old = profile.settings;
        let mut next = old;
        match key {
            "themeEnabled" => next.theme_enabled = enabled,
            "codexLinked" => {
                next.codex_linked = enabled;
                #[cfg(target_os = "linux")]
                if enabled {
                    next.opencode_linked = false;
                }
            }
            "dshLinked" => next.dsh_linked = enabled,
            "workbuddyLinked" => next.workbuddy_linked = enabled,
            "antigravityLinked" => next.antigravity_linked = enabled,
            "opencodeLinked" => {
                next.opencode_linked = enabled;
                #[cfg(target_os = "linux")]
                if enabled {
                    next.codex_linked = false;
                }
            }
            "showOutsideCodex" => next.show_outside_codex = enabled,
            "startAtLogin" => next.start_at_login = enabled,
            _ => return Err(io::Error::other("未知桌宠设置。")),
        }
        next.normalize();
        let change_startup = !self.test && key == "startAtLogin";
        if change_startup {
            super::platform::set_startup(enabled)?;
        }
        profile.settings = next;
        if let Err(error) = write_json(&self.pathname, &*profile) {
            profile.settings = old;
            if change_startup && super::platform::set_startup(old.start_at_login).is_err() {
                *self.startup_error.lock().unwrap() = "开机自启状态恢复失败。".into();
            }
            return Err(error);
        }
        if change_startup {
            self.startup_error.lock().unwrap().clear();
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_profile_starts_with_default_settings() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("profile.json"), b"{ \"settings\": ").unwrap();
        let runtime = Runtime::load(directory.path(), true).unwrap();
        assert!(!runtime.get().linked());
        assert_eq!(
            runtime.get().theme_enabled,
            Settings::default().theme_enabled
        );
        assert!(runtime.startup_error.lock().unwrap().contains("默认设置"));
    }

    #[test]
    fn readable_profile_keeps_its_settings() {
        let directory = tempfile::tempdir().unwrap();
        let profile = Profile {
            settings: Settings {
                codex_linked: true,
                ..Settings::default()
            },
        };
        write_json(&directory.path().join("profile.json"), &profile).unwrap();
        let runtime = Runtime::load(directory.path(), true).unwrap();
        assert!(runtime.get().codex_linked);
        assert!(runtime.startup_error.lock().unwrap().is_empty());
    }
}
