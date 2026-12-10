use serde::Deserialize;
use std::time::{Duration, Instant};

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MainSwitch {
    #[default]
    Proxy,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct TrayConfig {
    pub left_click: MainSwitch,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Config {
    pub tray: TrayConfig,
}

#[cfg(windows)]
impl Config {
    pub fn load() -> Result<Self, String> {
        let root = std::env::var_os("APPDATA").ok_or("无法定位用户配置目录 APPDATA")?;
        let path = std::path::PathBuf::from(root).join("SwitchBoard/config.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|e| format!("配置格式错误（{}）：{e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("无法读取配置（{}）：{e}", path.display())),
        }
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
