use crate::proxy::{ProxyProfile, validate_profile};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MainSwitch {
    #[default]
    Proxy,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct TrayConfig {
    pub left_click: MainSwitch,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct ProxySettings {
    pub profiles: Vec<ProxyProfile>,
}

/// Whole `config.toml`. Saving from the management window rewrites the
/// file from this struct, so comments and unknown fields are not kept.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Config {
    pub tray: TrayConfig,
    pub proxy: ProxySettings,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        for (index, profile) in self.proxy.profiles.iter().enumerate() {
            let others: Vec<ProxyProfile> = self
                .proxy
                .profiles
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != index)
                .map(|(_, profile)| profile.clone())
                .collect();
            validate_profile(profile, &others)
                .map_err(|e| format!("代理配置「{}」无效：{e}", profile.name))?;
        }
        Ok(())
    }

    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string(self).map_err(|e| format!("无法生成配置：{e}"))
    }

    #[cfg(windows)]
    pub fn path() -> Result<std::path::PathBuf, String> {
        let root = std::env::var_os("APPDATA").ok_or("无法定位用户配置目录 APPDATA")?;
        Ok(std::path::PathBuf::from(root).join("SwitchBoard/config.toml"))
    }

    #[cfg(windows)]
    pub fn load() -> Result<Self, String> {
        let path = Self::path()?;
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                Self::parse(&text).map_err(|e| format!("配置格式错误（{}）：{e}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("无法读取配置（{}）：{e}", path.display())),
        }
    }

    /// Atomically rewrite config.toml (temp file + rename in same directory).
    #[cfg(windows)]
    pub fn save(&self) -> Result<(), String> {
        self.validate()?;
        let path = Self::path()?;
        let dir = path
            .parent()
            .ok_or_else(|| "无法定位配置目录".to_string())?;
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("无法创建配置目录（{}）：{e}", dir.display()))?;
        let text = self.to_toml()?;
        let temp = dir.join("config.toml.tmp");
        std::fs::write(&temp, text)
            .map_err(|e| format!("无法写入配置（{}）：{e}", temp.display()))?;
        std::fs::rename(&temp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("无法保存配置（{}）：{e}", path.display())
        })
    }
}

#[derive(Default)]
pub(crate) struct ToggleGate {
    busy: bool,
    ready_at: Option<Instant>,
}

impl ToggleGate {
    pub fn begin(&mut self, clicked: Instant) -> bool {
        if self.busy || self.ready_at.is_some_and(|t| clicked < t) {
            return false;
        }
        self.busy = true;
        true
    }

    pub fn finish(&mut self, now: Instant) {
        self.busy = false;
        self.ready_at = Some(now + Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_explicit_main_switch_are_proxy() {
        for text in ["", "[tray]", "[tray]\nleft_click = 'proxy'"] {
            assert_eq!(
                toml::from_str::<Config>(text).unwrap().tray.left_click,
                MainSwitch::Proxy
            );
        }
        assert!(toml::from_str::<Config>("[tray]\nleft_click = 'typo'").is_err());
    }

    #[test]
    fn profiles_parse_from_config_toml() {
        let config = Config::parse(
            r#"
            [tray]
            left_click = "proxy"

            [[proxy.profiles]]
            name = "公司"
            server = "10.0.0.1:8080"
            override = "<local>;localhost;*.local"

            [[proxy.profiles]]
            name = "家里"
            server = "127.0.0.1:7890"
            "#,
        )
        .unwrap();
        assert_eq!(config.proxy.profiles.len(), 2);
        assert_eq!(config.proxy.profiles[0].name, "公司");
        assert_eq!(
            config.proxy.profiles[0].override_list,
            "<local>;localhost;*.local"
        );
        // Absent override defaults to empty.
        assert_eq!(config.proxy.profiles[1].override_list, "");
    }

    #[test]
    fn config_roundtrips_through_toml() {
        let mut config = Config::default();
        config.proxy.profiles = vec![
            ProxyProfile {
                name: "公司".into(),
                server: "10.0.0.1:8080".into(),
                override_list: "<local>;localhost".into(),
            },
            ProxyProfile {
                name: "家里".into(),
                server: "127.0.0.1:7890".into(),
                override_list: String::new(),
            },
        ];
        let text = config.to_toml().unwrap();
        assert!(text.contains("[[proxy.profiles]]"), "{text}");
        assert!(text.contains("override = \"<local>;localhost\""), "{text}");
        let back = Config::parse(&text).unwrap();
        assert_eq!(back.proxy.profiles, config.proxy.profiles);
        assert_eq!(back.tray.left_click, MainSwitch::Proxy);
    }

    #[test]
    fn invalid_profiles_in_config_are_rejected() {
        // Duplicate names.
        assert!(
            Config::parse(
                "[[proxy.profiles]]\nname='a'\nserver='1.1.1.1:80'\n\
             [[proxy.profiles]]\nname='a'\nserver='2.2.2.2:80'\n"
            )
            .is_err()
        );
        // Empty server.
        assert!(Config::parse("[[proxy.profiles]]\nname='a'\nserver=''\n").is_err());
        // Bad override entry.
        assert!(
            Config::parse(
                "[[proxy.profiles]]\nname='a'\nserver='1.1.1.1:80'\noverride='http://x'\n"
            )
            .is_err()
        );
    }

    #[test]
    fn long_running_toggle_and_queued_releases_are_not_replayed() {
        let t = Instant::now();
        let mut gate = ToggleGate::default();
        assert!(gate.begin(t));
        let end = t + Duration::from_secs(1);
        assert!(!gate.begin(end));
        gate.finish(end);
        assert!(!gate.begin(t));
        assert!(!gate.begin(end + Duration::from_millis(199)));
        assert!(gate.begin(end + Duration::from_millis(200)));
    }
}
