use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyState {
    Enabled,
    Disabled,
    Unavailable,
}

impl ProxyState {
    pub fn menu_label(self) -> &'static str {
        match self {
            Self::Enabled => "手动代理：已开启",
            Self::Disabled => "手动代理：已关闭",
            Self::Unavailable => "手动代理：不可用",
        }
    }

    pub fn toggle_label(self) -> &'static str {
        match self {
            Self::Enabled => "关闭代理",
            Self::Disabled => "开启代理",
            Self::Unavailable => "重新读取状态",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    pub enabled: bool,
    pub server: Option<String>,
    pub override_list: Option<String>,
    pub auto_config_url: Option<String>,
}

pub trait ProxyBackend: Send + Sync + 'static {
    fn read(&self) -> Result<ProxyConfig, String>;
    fn write_enabled(&self, enabled: bool) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyError {
    Read(String),
    Write(String),
    VerifyRead(String),
    VerificationMismatch { requested: bool, actual: bool },
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(message) => write!(f, "无法读取代理设置：{message}"),
            Self::Write(message) => write!(f, "无法更改代理设置：{message}"),
            Self::VerifyRead(message) => write!(f, "无法验证代理设置：{message}"),
            Self::VerificationMismatch { requested, actual } => write!(
                f,
                "代理设置未生效（期望状态：{}，实际状态：{}）",
                state_from_enabled(*requested).menu_label(),
                state_from_enabled(*actual).menu_label()
            ),
        }
    }
}

#[derive(Clone)]
pub struct ProxyController<B: ProxyBackend> {
    backend: Arc<B>,
    operation_lock: Arc<Mutex<()>>,
}

impl<B: ProxyBackend> ProxyController<B> {
    pub fn new(backend: Arc<B>) -> Self {
        Self {
            backend,
            operation_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn read_state(&self) -> Result<ProxyState, ProxyError> {
        self.backend
            .read()
            .map(|config| state_from_enabled(config.enabled))
            .map_err(ProxyError::Read)
    }

    pub fn toggle(&self) -> Result<ProxyState, ProxyError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| ProxyError::Read("上一次代理操作异常中止".into()))?;
        let current = self.backend.read().map_err(ProxyError::Read)?;
        let requested = !current.enabled;
        self.backend
            .write_enabled(requested)
            .map_err(ProxyError::Write)?;
        let observed = self.backend.read().map_err(ProxyError::VerifyRead)?;
        if observed.enabled != requested {
            return Err(ProxyError::VerificationMismatch {
                requested,
                actual: observed.enabled,
            });
        }
        Ok(state_from_enabled(observed.enabled))
    }
}

pub fn state_from_enabled(enabled: bool) -> ProxyState {
    if enabled {
        ProxyState::Enabled
    } else {
        ProxyState::Disabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MemoryBackend(Mutex<ProxyConfig>);

    impl ProxyBackend for MemoryBackend {
        fn read(&self) -> Result<ProxyConfig, String> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn write_enabled(&self, enabled: bool) -> Result<(), String> {
            self.0.lock().unwrap().enabled = enabled;
            Ok(())
        }
    }

    fn backend(enabled: bool) -> Arc<MemoryBackend> {
        Arc::new(MemoryBackend(Mutex::new(ProxyConfig {
            enabled,
            server: Some("127.0.0.1:8080".into()),
            override_list: Some("localhost;*.example.com".into()),
            auto_config_url: Some("https://example.com/proxy.pac".into()),
        })))
    }

    #[test]
    fn tray_labels_cover_enabled_disabled_and_unavailable_states() {
        assert_eq!(ProxyState::Enabled.menu_label(), "手动代理：已开启");
        assert_eq!(ProxyState::Disabled.menu_label(), "手动代理：已关闭");
        assert_eq!(ProxyState::Unavailable.menu_label(), "手动代理：不可用");
        assert_eq!(ProxyState::Enabled.toggle_label(), "关闭代理");
        assert_eq!(ProxyState::Disabled.toggle_label(), "开启代理");
        assert_eq!(ProxyState::Unavailable.toggle_label(), "重新读取状态");
    }

    struct UnavailableBackend;

    impl ProxyBackend for UnavailableBackend {
        fn read(&self) -> Result<ProxyConfig, String> {
            Err("settings unavailable".into())
        }

        fn write_enabled(&self, _enabled: bool) -> Result<(), String> {
            unreachable!("unavailable proxy state must not attempt a toggle")
        }
    }

    #[test]
    fn read_failure_is_reported_as_unavailable() {
        let controller = ProxyController::new(Arc::new(UnavailableBackend));
        assert_eq!(
            controller.read_state(),
            Err(ProxyError::Read("settings unavailable".into()))
        );
    }

    struct RefusingBackend(Mutex<ProxyConfig>);

    impl ProxyBackend for RefusingBackend {
        fn read(&self) -> Result<ProxyConfig, String> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn write_enabled(&self, _enabled: bool) -> Result<(), String> {
            Err("access denied".into())
        }
    }

    #[test]
    fn failed_write_does_not_claim_requested_state() {
        let backend = Arc::new(RefusingBackend(Mutex::new(ProxyConfig {
            enabled: false,
            server: Some("127.0.0.1:8080".into()),
            override_list: None,
            auto_config_url: None,
        })));
        let controller = ProxyController::new(backend);

        assert_eq!(
            controller.toggle(),
            Err(ProxyError::Write("access denied".into()))
        );
        assert_eq!(controller.read_state(), Ok(ProxyState::Disabled));
    }

    struct IgnoringWriteBackend(Mutex<ProxyConfig>);

    impl ProxyBackend for IgnoringWriteBackend {
        fn read(&self) -> Result<ProxyConfig, String> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn write_enabled(&self, _enabled: bool) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn toggle_reports_mismatch_when_write_is_not_applied() {
        let backend = Arc::new(IgnoringWriteBackend(Mutex::new(ProxyConfig {
            enabled: false,
            server: None,
            override_list: None,
            auto_config_url: None,
        })));
        let controller = ProxyController::new(backend);

        assert_eq!(
            controller.toggle(),
            Err(ProxyError::VerificationMismatch {
                requested: true,
                actual: false,
            })
        );
    }

    #[test]
    fn toggle_changes_only_enabled_bit_and_preserves_proxy_values() {
        let backend = backend(false);
        let controller = ProxyController::new(backend.clone());
        assert_eq!(controller.toggle(), Ok(ProxyState::Enabled));
        let after_enable = backend.read().unwrap();
        assert!(after_enable.enabled);
        assert_eq!(after_enable.server.as_deref(), Some("127.0.0.1:8080"));
        assert_eq!(
            after_enable.override_list.as_deref(),
            Some("localhost;*.example.com")
        );
        assert_eq!(
            after_enable.auto_config_url.as_deref(),
            Some("https://example.com/proxy.pac")
        );

        assert_eq!(controller.toggle(), Ok(ProxyState::Disabled));
        let after_disable = backend.read().unwrap();
        assert!(!after_disable.enabled);
        assert_eq!(after_disable.server, after_enable.server);
        assert_eq!(after_disable.override_list, after_enable.override_list);
        assert_eq!(after_disable.auto_config_url, after_enable.auto_config_url);
    }
}
