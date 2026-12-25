use serde::{Deserialize, Serialize};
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

/// One named manual-proxy profile from `[[proxy.profiles]]` in config.toml.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyProfile {
    pub name: String,
    pub server: String,
    /// Semicolon-separated bypass list (`ProxyOverride` format); empty = none.
    #[serde(default, rename = "override", skip_serializing_if = "String::is_empty")]
    pub override_list: String,
}

/// Bypass entries pre-filled for a newly created profile.
pub const DEFAULT_OVERRIDE_ENTRIES: [&str; 4] = ["<local>", "localhost", "127.0.0.1", "*.local"];

/// Parse the bypass-list input box: entries separated by `;` (commas and
/// newlines are tolerated too), trimmed, de-duplicated in order, each
/// validated. Returns the stored semicolon string (no spaces), which is
/// also the `ProxyOverride` registry format.
pub fn parse_override_input(raw: &str) -> Result<String, String> {
    let mut entries: Vec<String> = Vec::new();
    for part in raw.split([';', ',', '\n', '\r']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        validate_override_entry(part)?;
        if !entries.iter().any(|entry| entry == part) {
            entries.push(part.to_string());
        }
    }
    Ok(entries.join(";"))
}

/// Format a stored semicolon string for the input box (`; ` separated).
pub fn format_override_input(stored: &str) -> String {
    split_override(stored).join("; ")
}

/// Input-box text pre-filled for a newly created profile.
pub fn default_override_input() -> String {
    DEFAULT_OVERRIDE_ENTRIES.join("; ")
}

pub fn split_override(value: &str) -> Vec<String> {
    value
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Normalize an optional registry/config override for comparison:
/// absent and empty both mean "no bypass list".
pub fn normalize_override(value: Option<&str>) -> String {
    value
        .map(|v| split_override(v).join(";"))
        .unwrap_or_default()
}

pub fn validate_override_entry(entry: &str) -> Result<(), String> {
    if entry.chars().any(char::is_whitespace) || entry.contains("://") {
        return Err(format!(
            "例外地址「{entry}」格式不对：不要带空格和 http:// 前缀，只写主机名或通配。"
        ));
    }
    Ok(())
}

/// Validate a profile being saved. `existing` is every other profile
/// (the one being edited must be excluded by the caller).
pub fn validate_profile(profile: &ProxyProfile, existing: &[ProxyProfile]) -> Result<(), String> {
    let name = profile.name.trim();
    if name.is_empty() {
        return Err("名称不能为空。".into());
    }
    let server = profile.server.trim();
    if server.is_empty() {
        return Err("代理地址不能为空，例如 10.0.0.1:8080。".into());
    }
    if server.chars().any(char::is_whitespace) {
        return Err("代理地址不能包含空格。".into());
    }
    if existing.iter().any(|other| other.name.trim() == name) {
        return Err(format!("已经有一组叫「{name}」的配置了，换个名称。"));
    }
    for entry in split_override(&profile.override_list) {
        validate_override_entry(&entry)?;
    }
    Ok(())
}

/// Whether the management form differs from its saved baseline. Name and
/// server compare trimmed; the bypass input compares by parsed result, so
/// reformatting (spacing, duplicate entries) is not a change. Input that
/// fails to parse always counts as changed. For a new profile the baseline
/// is empty name/server plus the pre-filled default bypass list.
pub fn profile_form_dirty(
    name: &str,
    server: &str,
    override_input: &str,
    baseline: &ProxyProfile,
) -> bool {
    if name.trim() != baseline.name.trim() || server.trim() != baseline.server.trim() {
        return true;
    }
    match parse_override_input(override_input) {
        Ok(parsed) => parsed != normalize_override(Some(&baseline.override_list)),
        Err(_) => true,
    }
}

/// Which form field a validation error belongs to, for focusing it:
/// `"name"`, `"server"` or `"override"` (unknown errors map to `"name"`).
pub fn profile_error_field(error: &str) -> &'static str {
    if error.contains("代理地址") {
        "server"
    } else if error.contains("例外地址") {
        "override"
    } else {
        "name"
    }
}

/// Index of the profile matching the current registry server + override,
/// regardless of whether the proxy is enabled. `None` means 自定义.
pub fn matching_profile(profiles: &[ProxyProfile], current: &ProxyConfig) -> Option<usize> {
    let server = current.server.as_deref().unwrap_or("").trim();
    if server.is_empty() {
        return None;
    }
    let override_list = normalize_override(current.override_list.as_deref());
    profiles.iter().position(|profile| {
        profile.server.trim() == server
            && normalize_override(Some(&profile.override_list)) == override_list
    })
}

/// Status line for the tray menu / tooltip.
pub fn status_label(
    state: ProxyState,
    profiles: &[ProxyProfile],
    current: Option<&ProxyConfig>,
) -> String {
    match state {
        ProxyState::Unavailable => ProxyState::Unavailable.menu_label().to_string(),
        ProxyState::Disabled => ProxyState::Disabled.menu_label().to_string(),
        ProxyState::Enabled => match current.and_then(|c| matching_profile(profiles, c)) {
            Some(index) => format!("手动代理：已开启（{}）", profiles[index].name),
            None if profiles.is_empty() => ProxyState::Enabled.menu_label().to_string(),
            None => "手动代理：已开启（自定义）".to_string(),
        },
    }
}

pub trait ProxyBackend: Send + Sync + 'static {
    fn read(&self) -> Result<ProxyConfig, String>;
    fn write_enabled(&self, enabled: bool) -> Result<(), String>;
    /// Write server + override and enable the manual proxy.
    fn write_profile(&self, profile: &ProxyProfile) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyError {
    Read(String),
    Write(String),
    VerifyRead(String),
    VerificationMismatch {
        requested: bool,
        actual: bool,
    },
    /// Enabling was refused because no proxy server address is configured.
    MissingServer,
    /// A profile was applied but the read-back values differ.
    ProfileMismatch {
        profile: String,
    },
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
            Self::MissingServer => {
                write!(
                    f,
                    "尚未配置代理地址，无法开启。请先在「管理代理配置」中添加一组配置。"
                )
            }
            Self::ProfileMismatch { profile } => {
                write!(f, "代理配置「{profile}」未完全生效，请检查系统代理设置。")
            }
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
        self.read_config()
            .map(|config| state_from_enabled(config.enabled))
    }

    pub fn read_config(&self) -> Result<ProxyConfig, ProxyError> {
        self.backend.read().map_err(ProxyError::Read)
    }

    pub fn toggle(&self) -> Result<ProxyState, ProxyError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| ProxyError::Read("上一次代理操作异常中止".into()))?;
        let current = self.backend.read().map_err(ProxyError::Read)?;
        let requested = !current.enabled;
        if requested && current.server.as_deref().unwrap_or("").trim().is_empty() {
            return Err(ProxyError::MissingServer);
        }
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

    /// Apply a profile: write server + override, enable, then read back
    /// and verify every field before claiming success.
    pub fn apply_profile(&self, profile: &ProxyProfile) -> Result<ProxyState, ProxyError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| ProxyError::Read("上一次代理操作异常中止".into()))?;
        self.backend
            .write_profile(profile)
            .map_err(ProxyError::Write)?;
        let observed = self.backend.read().map_err(ProxyError::VerifyRead)?;
        let matches = observed.enabled
            && observed.server.as_deref().unwrap_or("").trim() == profile.server.trim()
            && normalize_override(observed.override_list.as_deref())
                == normalize_override(Some(&profile.override_list));
        if !matches {
            return Err(ProxyError::ProfileMismatch {
                profile: profile.name.clone(),
            });
        }
        Ok(ProxyState::Enabled)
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

        fn write_profile(&self, profile: &ProxyProfile) -> Result<(), String> {
            let mut config = self.0.lock().unwrap();
            config.enabled = true;
            config.server = Some(profile.server.clone());
            config.override_list = if profile.override_list.is_empty() {
                None
            } else {
                Some(profile.override_list.clone())
            };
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

        fn write_profile(&self, _profile: &ProxyProfile) -> Result<(), String> {
            unreachable!("unavailable proxy state must not attempt a profile apply")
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

        fn write_profile(&self, _profile: &ProxyProfile) -> Result<(), String> {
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

        fn write_profile(&self, _profile: &ProxyProfile) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn toggle_reports_mismatch_when_write_is_not_applied() {
        let backend = Arc::new(IgnoringWriteBackend(Mutex::new(ProxyConfig {
            enabled: false,
            server: Some("127.0.0.1:8080".into()),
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

    fn profile(name: &str, server: &str, override_list: &str) -> ProxyProfile {
        ProxyProfile {
            name: name.into(),
            server: server.into(),
            override_list: override_list.into(),
        }
    }

    #[test]
    fn enabling_with_empty_server_is_refused() {
        for server in [None, Some(String::new()), Some("  ".into())] {
            let backend = Arc::new(MemoryBackend(Mutex::new(ProxyConfig {
                enabled: false,
                server,
                override_list: None,
                auto_config_url: None,
            })));
            let controller = ProxyController::new(backend);
            assert_eq!(controller.toggle(), Err(ProxyError::MissingServer));
            assert_eq!(controller.read_state(), Ok(ProxyState::Disabled));
        }
    }

    #[test]
    fn apply_profile_writes_and_verifies_all_fields() {
        let backend = backend(false);
        let controller = ProxyController::new(backend.clone());
        let company = profile("公司", "10.0.0.1:8080", "<local>;localhost");
        assert_eq!(controller.apply_profile(&company), Ok(ProxyState::Enabled));
        let after = backend.read().unwrap();
        assert!(after.enabled);
        assert_eq!(after.server.as_deref(), Some("10.0.0.1:8080"));
        assert_eq!(after.override_list.as_deref(), Some("<local>;localhost"));

        // Empty override clears the stored value.
        let home = profile("家里", "127.0.0.1:7890", "");
        assert_eq!(controller.apply_profile(&home), Ok(ProxyState::Enabled));
        assert_eq!(backend.read().unwrap().override_list, None);
    }

    #[test]
    fn apply_profile_reports_mismatch_when_write_is_ignored() {
        let backend = Arc::new(IgnoringWriteBackend(Mutex::new(ProxyConfig {
            enabled: false,
            server: Some("127.0.0.1:8080".into()),
            override_list: None,
            auto_config_url: None,
        })));
        let controller = ProxyController::new(backend);
        assert_eq!(
            controller.apply_profile(&profile("公司", "10.0.0.1:8080", "")),
            Err(ProxyError::ProfileMismatch {
                profile: "公司".into()
            })
        );
    }

    #[test]
    fn matching_profile_uses_server_and_normalized_override() {
        let profiles = vec![
            profile("公司", "10.0.0.1:8080", "<local>;localhost"),
            profile("家里", "127.0.0.1:7890", ""),
        ];
        let current = |server: Option<&str>, override_list: Option<&str>| ProxyConfig {
            enabled: true,
            server: server.map(str::to_string),
            override_list: override_list.map(str::to_string),
            auto_config_url: None,
        };
        assert_eq!(
            matching_profile(
                &profiles,
                &current(Some("10.0.0.1:8080"), Some("<local>; localhost"))
            ),
            Some(0)
        );
        // Absent override and empty override are the same profile.
        assert_eq!(
            matching_profile(&profiles, &current(Some("127.0.0.1:7890"), None)),
            Some(1)
        );
        assert_eq!(
            matching_profile(&profiles, &current(Some("127.0.0.1:7890"), Some(""))),
            Some(1)
        );
        // Same server, different bypass list: custom.
        assert_eq!(
            matching_profile(&profiles, &current(Some("10.0.0.1:8080"), None)),
            None
        );
        assert_eq!(matching_profile(&profiles, &current(None, None)), None);
        assert_eq!(matching_profile(&[], &current(Some("x:1"), None)), None);
    }

    #[test]
    fn status_label_names_profile_custom_or_plain() {
        let profiles = vec![profile("公司", "10.0.0.1:8080", "")];
        let on = ProxyConfig {
            enabled: true,
            server: Some("10.0.0.1:8080".into()),
            override_list: None,
            auto_config_url: None,
        };
        assert_eq!(
            status_label(ProxyState::Enabled, &profiles, Some(&on)),
            "手动代理：已开启（公司）"
        );
        let custom = ProxyConfig {
            server: Some("1.2.3.4:80".into()),
            ..on.clone()
        };
        assert_eq!(
            status_label(ProxyState::Enabled, &profiles, Some(&custom)),
            "手动代理：已开启（自定义）"
        );
        assert_eq!(
            status_label(ProxyState::Enabled, &[], Some(&custom)),
            "手动代理：已开启"
        );
        assert_eq!(
            status_label(ProxyState::Disabled, &profiles, Some(&on)),
            "手动代理：已关闭"
        );
        assert_eq!(
            status_label(ProxyState::Unavailable, &profiles, None),
            "手动代理：不可用"
        );
    }

    #[test]
    fn parse_override_input_splits_trims_dedupes() {
        assert_eq!(
            default_override_input(),
            "<local>; localhost; 127.0.0.1; *.local"
        );
        assert_eq!(
            parse_override_input(&default_override_input()).unwrap(),
            "<local>;localhost;127.0.0.1;*.local"
        );
        // Commas/newlines tolerated, empties dropped, duplicates removed.
        assert_eq!(
            parse_override_input("192.168.*; 10.*,localhost\n192.168.*;; ").unwrap(),
            "192.168.*;10.*;localhost"
        );
        assert_eq!(parse_override_input("").unwrap(), "");
        assert_eq!(parse_override_input(" ; ; ").unwrap(), "");
        assert_eq!(
            format_override_input("<local>;localhost"),
            "<local>; localhost"
        );
        assert_eq!(format_override_input(""), "");
    }

    #[test]
    fn parse_override_input_rejects_bad_entries() {
        let error = parse_override_input("ok.local; http://example.com").unwrap_err();
        assert!(error.contains("http://example.com"), "{error}");
        assert!(parse_override_input("exa mple.com").is_err());
    }

    #[test]
    fn validate_profile_checks_name_server_duplicates_and_override() {
        let existing = vec![profile("公司", "10.0.0.1:8080", "")];
        assert!(validate_profile(&profile("家里", "127.0.0.1:7890", "<local>"), &existing).is_ok());
        assert!(validate_profile(&profile(" ", "127.0.0.1:7890", ""), &existing).is_err());
        assert!(validate_profile(&profile("家里", "", ""), &existing).is_err());
        assert!(validate_profile(&profile("家里", "127.0.0.1: 7890", ""), &existing).is_err());
        assert!(validate_profile(&profile("公司", "127.0.0.1:7890", ""), &existing).is_err());
        assert!(
            validate_profile(&profile("家里", "127.0.0.1:7890", "http://x"), &existing).is_err()
        );
    }

    #[test]
    fn profile_form_dirty_compares_content_not_keystrokes() {
        let baseline = profile("公司", "10.0.0.1:8080", "<local>;localhost");
        // Identical, and merely reformatted, input is clean.
        assert!(!profile_form_dirty(
            "公司",
            "10.0.0.1:8080",
            "<local>; localhost",
            &baseline
        ));
        assert!(!profile_form_dirty(
            " 公司 ",
            " 10.0.0.1:8080 ",
            "<local>, localhost; <local>",
            &baseline
        ));
        // Any real change is dirty; so is unparseable bypass input.
        assert!(profile_form_dirty(
            "家里",
            "10.0.0.1:8080",
            "<local>;localhost",
            &baseline
        ));
        assert!(profile_form_dirty(
            "公司",
            "10.0.0.1:7890",
            "<local>;localhost",
            &baseline
        ));
        assert!(profile_form_dirty(
            "公司",
            "10.0.0.1:8080",
            "<local>",
            &baseline
        ));
        assert!(profile_form_dirty(
            "公司",
            "10.0.0.1:8080",
            "http://x",
            &baseline
        ));
        // New-profile baseline: empty fields plus the pre-filled defaults.
        let new_baseline = profile(
            "",
            "",
            &parse_override_input(&default_override_input()).unwrap(),
        );
        assert!(!profile_form_dirty(
            "",
            "",
            &default_override_input(),
            &new_baseline
        ));
        assert!(profile_form_dirty(
            "家里",
            "",
            &default_override_input(),
            &new_baseline
        ));
    }

    #[test]
    fn profile_error_field_maps_validation_errors() {
        assert_eq!(profile_error_field("名称不能为空。"), "name");
        assert_eq!(
            profile_error_field("已经有一组叫「公司」的配置了，换个名称。"),
            "name"
        );
        assert_eq!(profile_error_field("代理地址不能为空。"), "server");
        assert_eq!(profile_error_field("代理地址不能包含空格。"), "server");
        assert_eq!(
            profile_error_field("例外地址「http://x」格式不对。"),
            "override"
        );
        assert_eq!(profile_error_field("其他错误"), "name");
    }
}
