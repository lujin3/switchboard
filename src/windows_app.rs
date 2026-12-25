use crate::manager_window;
use crate::proxy::{
    ProxyBackend, ProxyConfig, ProxyController, ProxyProfile, ProxyState, matching_profile,
    status_label,
};
use crate::tray_interaction::{Config, MainSwitch, ToggleGate};
use std::{
    ffi::c_void,
    sync::{Arc, Mutex},
    thread,
    time::Instant,
};
use tao::{
    event::Event,
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HANDLE, WAIT_OBJECT_0},
    Networking::WinInet::{
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
    },
    System::{
        Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_QUERY_VALUE, REG_NOTIFY_CHANGE_LAST_SET,
            RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW,
        },
        Threading::{CreateEventW, WaitForSingleObject},
    },
};

const INTERNET_SETTINGS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
const PROXY_ENABLE: &str = "ProxyEnable";
const PROXY_SERVER: &str = "ProxyServer";
const PROXY_OVERRIDE: &str = "ProxyOverride";
const ERROR_ITEM_ID: &str = "proxy-error";
const TOGGLE_ITEM_ID: &str = "proxy-toggle";
const MANAGE_ITEM_ID: &str = "proxy-manage";
const QUIT_ITEM_ID: &str = "quit";
const PROFILE_ITEM_PREFIX: &str = "proxy-profile-";

struct RegistryWatcherHandles {
    key: HKEY,
    event: HANDLE,
}

impl Drop for RegistryWatcherHandles {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.key);
            CloseHandle(self.event);
        }
    }
}

pub(crate) enum AppEvent {
    Quit,
    MainSwitchReleased(Instant),
    MenuSwitchSelected(Instant),
    ProfileSelected(usize, Instant),
    ManageSelected,
    OperationFinished(Result<ProxyState, crate::proxy::ProxyError>),
    /// Profiles were saved/deleted in the management window. `apply` is set
    /// when the edited profile is the active one and the proxy is enabled.
    ProfilesChanged {
        apply: Option<ProxyProfile>,
    },
    ProxySettingsChanged,
    WatcherFailed(String),
}

#[derive(Default)]
struct WindowsProxyBackend;

fn notify_wininet() {
    for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
        let ok = unsafe { InternetSetOptionW(std::ptr::null_mut(), option, std::ptr::null(), 0) };
        if ok == 0 {
            eprintln!(
                "代理设置已写入，但未能通知 WinInet：{}",
                std::io::Error::last_os_error()
            );
        }
    }
    // The registry values are authoritative. Their change notification also
    // wakes the watcher, so a WinInet broadcast failure does not undo a write.
}

impl ProxyBackend for WindowsProxyBackend {
    fn read(&self) -> Result<ProxyConfig, String> {
        Ok(ProxyConfig {
            enabled: read_proxy_enabled()?,
            server: read_string(PROXY_SERVER)?,
            override_list: read_string(PROXY_OVERRIDE)?,
            auto_config_url: None,
        })
    }

    fn write_enabled(&self, enabled: bool) -> Result<(), String> {
        write_proxy_enabled(enabled)?;
        notify_wininet();
        Ok(())
    }

    fn write_profile(&self, profile: &ProxyProfile) -> Result<(), String> {
        write_string(PROXY_SERVER, &profile.server)?;
        if profile.override_list.trim().is_empty() {
            delete_value(PROXY_OVERRIDE)?;
        } else {
            write_string(PROXY_OVERRIDE, &profile.override_list)?;
        }
        write_proxy_enabled(true)?;
        notify_wininet();
        Ok(())
    }
}

fn subkey_wide() -> Vec<u16> {
    INTERNET_SETTINGS.encode_utf16().chain(Some(0)).collect()
}

fn read_proxy_enabled() -> Result<bool, String> {
    Ok(read_dword(&subkey_wide(), PROXY_ENABLE)? != 0)
}

fn read_dword(subkey: &[u16], name: &str) -> Result<u32, String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_DWORD, RegGetValueW};
    let value: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast::<c_void>(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(0);
    }
    if status != 0 {
        return Err(format!("无法读取注册表项 {name}（错误码：{status}）"));
    }
    Ok(data)
}

fn read_string(name: &str) -> Result<Option<String>, String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
    let subkey = subkey_wide();
    let value: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != 0 {
        return Err(format!("无法读取注册表项 {name}（错误码：{status}）"));
    }
    if size == 0 {
        return Ok(Some(String::new()));
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast::<c_void>(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != 0 {
        return Err(format!("无法读取注册表项 {name}（错误码：{status}）"));
    }
    let units = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..units]);
    Ok(Some(text.trim_end_matches('\0').to_string()))
}

fn write_proxy_enabled(enabled: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{REG_DWORD, RegSetKeyValueW};
    let subkey = subkey_wide();
    let value: Vec<u16> = PROXY_ENABLE.encode_utf16().chain(Some(0)).collect();
    let data = u32::from(enabled);
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            REG_DWORD,
            (&data as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    if status != 0 {
        return Err(format!("无法写入注册表（错误码：{status}）"));
    }
    Ok(())
}

fn write_string(name: &str, text: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{REG_SZ, RegSetKeyValueW};
    let subkey = subkey_wide();
    let value: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let data: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            REG_SZ,
            data.as_ptr().cast::<c_void>(),
            (data.len() * 2) as u32,
        )
    };
    if status != 0 {
        return Err(format!("无法写入注册表项 {name}（错误码：{status}）"));
    }
    Ok(())
}

fn delete_value(name: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::RegDeleteKeyValueW;
    let subkey = subkey_wide();
    let value: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey.as_ptr(), value.as_ptr()) };
    if status != 0 && status != ERROR_FILE_NOT_FOUND {
        return Err(format!("无法删除注册表项 {name}（错误码：{status}）"));
    }
    Ok(())
}

fn open_watcher_handles() -> Result<RegistryWatcherHandles, String> {
    let subkey = subkey_wide();
    let mut key = std::ptr::null_mut();
    let open = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_NOTIFY | KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if open != 0 {
        return Err(format!("无法监听代理设置（错误码：{open}）"));
    }
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    if event.is_null() {
        let error = std::io::Error::last_os_error();
        unsafe { RegCloseKey(key) };
        return Err(format!("无法创建监听事件：{error}"));
    }

    Ok(RegistryWatcherHandles { key, event })
}

fn arm_watcher(handles: &RegistryWatcherHandles) -> Result<(), String> {
    let result = unsafe {
        RegNotifyChangeKeyValue(handles.key, 0, REG_NOTIFY_CHANGE_LAST_SET, handles.event, 1)
    };
    if result != 0 {
        return Err(format!("无法注册变更通知（错误码：{result}）"));
    }
    Ok(())
}

fn start_proxy_watcher(proxy: EventLoopProxy<AppEvent>) -> Result<(), String> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    thread::Builder::new()
        .name("proxy-settings-watch".into())
        .spawn(move || {
            let handles = match open_watcher_handles().and_then(|handles| {
                arm_watcher(&handles)?;
                Ok(handles)
            }) {
                Ok(handles) => handles,
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            if ready_tx.send(Ok(())).is_err() {
                return;
            }
            loop {
                if unsafe { WaitForSingleObject(handles.event, u32::MAX) } != WAIT_OBJECT_0 {
                    let _ =
                        proxy.send_event(AppEvent::WatcherFailed("等待代理设置变更失败".into()));
                    break;
                }
                if let Err(error) = arm_watcher(&handles) {
                    let _ = proxy.send_event(AppEvent::WatcherFailed(error));
                    break;
                }
                if proxy.send_event(AppEvent::ProxySettingsChanged).is_err() {
                    break;
                }
            }
        })
        .map_err(|error| format!("无法启动监听线程：{error}"))?;
    ready_rx
        .recv()
        .map_err(|_| "监听线程在初始化完成前已退出".to_owned())?
}

const ICON_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

struct TrayIcons(Vec<(Icon, Icon)>);

impl TrayIcons {
    fn load() -> Result<Self, String> {
        ICON_SIZES
            .into_iter()
            .map(|size| {
                // Resource groups 2 and 3 are on.ico and off.ico in switchboard.rc.
                let load = |id| {
                    Icon::from_resource(id, Some((size, size)))
                        .map_err(|error| format!("无法加载 {size} 像素托盘图标：{error}"))
                };
                Ok((load(2)?, load(3)?))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    fn get(&self, (index, enabled): (usize, bool)) -> Icon {
        let (on, off) = &self.0[index];
        if enabled { on.clone() } else { off.clone() }
    }
}

fn tray_icon_key(state: ProxyState) -> (usize, bool) {
    use windows_sys::Win32::UI::{
        HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi},
        WindowsAndMessaging::{FindWindowW, SM_CXSMICON},
    };
    // Use the taskbar's DPI, not the DPI of an invisible application window.
    let size = unsafe {
        let taskbar = FindWindowW(windows_sys::core::w!("Shell_TrayWnd"), std::ptr::null());
        let dpi = GetDpiForWindow(taskbar);
        GetSystemMetricsForDpi(SM_CXSMICON, if dpi == 0 { GetDpiForSystem() } else { dpi })
    }
    .max(16) as u32;
    let index = ICON_SIZES
        .iter()
        .position(|&n| n >= size)
        .unwrap_or(ICON_SIZES.len() - 1);
    (index, state == ProxyState::Enabled)
}

fn build_menu(
    state: ProxyState,
    current: Option<&ProxyConfig>,
    profiles: &[ProxyProfile],
    error: Option<&str>,
) -> Result<Menu, String> {
    let menu = Menu::new();
    let fail = |error| format!("无法创建托盘菜单：{error}");
    let status = MenuItem::new(status_label(state, profiles, current), false, None);
    menu.append(&status).map_err(fail)?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(fail)?;

    let matched = current.and_then(|config| matching_profile(profiles, config));
    for (index, profile) in profiles.iter().enumerate() {
        let mark = if matched == Some(index) { "✓" } else { " " };
        let item = MenuItem::with_id(
            format!("{PROFILE_ITEM_PREFIX}{index}"),
            format!("{mark} {}    {}", profile.name, profile.server),
            true,
            None,
        );
        menu.append(&item).map_err(fail)?;
    }
    if !profiles.is_empty() {
        menu.append(&PredefinedMenuItem::separator())
            .map_err(fail)?;
    }

    let toggle = MenuItem::with_id(TOGGLE_ITEM_ID, state.toggle_label(), true, None);
    menu.append(&toggle).map_err(fail)?;
    let manage = MenuItem::with_id(MANAGE_ITEM_ID, "管理代理配置…", true, None);
    menu.append(&manage).map_err(fail)?;
    if let Some(message) = error {
        let error_item = MenuItem::with_id(ERROR_ITEM_ID, message, false, None);
        menu.append(&error_item).map_err(fail)?;
    }
    menu.append(&PredefinedMenuItem::separator())
        .map_err(fail)?;
    let quit = MenuItem::with_id(QUIT_ITEM_ID, "退出", true, None);
    menu.append(&quit).map_err(fail)?;
    Ok(menu)
}

fn replace_menu(
    tray: &tray_icon::TrayIcon,
    state: ProxyState,
    current: Option<&ProxyConfig>,
    profiles: &[ProxyProfile],
    error: Option<&str>,
) -> Result<(), String> {
    let menu = build_menu(state, current, profiles, error)?;
    tray.set_menu(Some(Box::new(menu)));
    Ok(())
}

type Controller = Arc<ProxyController<WindowsProxyBackend>>;

/// Read the current registry state. When the watcher is down the displayed
/// state is Unavailable: without change notifications it cannot be trusted.
fn snapshot(
    controller: &Controller,
    watcher_active: bool,
) -> (ProxyState, Option<ProxyConfig>, Option<String>) {
    match controller.read_config() {
        Ok(config) => {
            let state = if watcher_active {
                if config.enabled {
                    ProxyState::Enabled
                } else {
                    ProxyState::Disabled
                }
            } else {
                ProxyState::Unavailable
            };
            (state, Some(config), None)
        }
        Err(error) => (ProxyState::Unavailable, None, Some(error.to_string())),
    }
}

enum Operation {
    Toggle,
    Apply(ProxyProfile),
}

fn spawn_operation(
    controller: &Controller,
    proxy: &EventLoopProxy<AppEvent>,
    operation: Operation,
) -> Result<(), String> {
    let controller = Arc::clone(controller);
    let events = proxy.clone();
    thread::Builder::new()
        .name("proxy-operation".into())
        .spawn(move || {
            let result = match &operation {
                Operation::Toggle => controller.toggle(),
                Operation::Apply(profile) => controller.apply_profile(profile),
            };
            let _ = events.send_event(AppEvent::OperationFinished(result));
        })
        .map(|_| ())
        .map_err(|error| format!("无法启动切换线程：{error}"))
}

pub fn run() -> Result<(), String> {
    let config = Arc::new(Mutex::new(Config::load()?));
    let left_click = config
        .lock()
        .map_err(|_| "配置状态异常".to_string())?
        .tray
        .left_click;
    let controller: Controller = Arc::new(ProxyController::new(Arc::new(WindowsProxyBackend)));
    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let watcher_error = start_proxy_watcher(proxy.clone()).err();
    let mut watcher_active = watcher_error.is_none();
    let (mut state, mut current, mut last_error) = snapshot(&controller, watcher_active);
    if let Some(error) = watcher_error {
        state = ProxyState::Unavailable;
        last_error = Some(error);
    }
    let profiles = config
        .lock()
        .map_err(|_| "配置状态异常".to_string())?
        .proxy
        .profiles
        .clone();
    let menu = build_menu(state, current.as_ref(), &profiles, last_error.as_deref())?;
    let icons = TrayIcons::load()?;
    let mut current_icon = tray_icon_key(state);
    let tray = TrayIconBuilder::new()
        .with_icon(icons.get(current_icon))
        .with_menu_on_left_click(false)
        .with_tooltip(status_label(state, &profiles, current.as_ref()))
        .with_menu(Box::new(menu))
        .build()
        .map_err(|error| format!("无法创建托盘图标：{error}"))?;

    let proxy_for_click = proxy.clone();
    let tray_id = tray.id().clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            id,
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
            && id == tray_id
        {
            match left_click {
                MainSwitch::Proxy => {
                    let _ =
                        proxy_for_click.send_event(AppEvent::MainSwitchReleased(Instant::now()));
                }
            }
        }
    }));
    let proxy_for_menu = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let id = event.id.as_ref();
        let action = match id {
            QUIT_ITEM_ID => AppEvent::Quit,
            TOGGLE_ITEM_ID => AppEvent::MenuSwitchSelected(Instant::now()),
            MANAGE_ITEM_ID => AppEvent::ManageSelected,
            _ => match id
                .strip_prefix(PROFILE_ITEM_PREFIX)
                .and_then(|index| index.parse::<usize>().ok())
            {
                Some(index) => AppEvent::ProfileSelected(index, Instant::now()),
                None => return,
            },
        };
        let _ = proxy_for_menu.send_event(action);
    }));
    let mut gate = ToggleGate::default();
    let _keep_tray_alive = tray;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let refresh_icon = matches!(event, Event::MainEventsCleared);
        if let Event::UserEvent(app_event) = event {
            match app_event {
                AppEvent::Quit => {
                    *control_flow = ControlFlow::Exit;
                    return;
                }
                AppEvent::ManageSelected => {
                    let events = proxy.clone();
                    let on_profiles_changed = Box::new(move |apply: Option<ProxyProfile>| {
                        let _ = events.send_event(AppEvent::ProfilesChanged { apply });
                    });
                    let controller_for_manager = Arc::clone(&controller);
                    let active_profile = Box::new(move |profiles: &[ProxyProfile]| {
                        let current = controller_for_manager.read_config().ok()?;
                        if current.enabled {
                            matching_profile(profiles, &current)
                        } else {
                            None
                        }
                    });
                    if let Err(error) = manager_window::open_or_focus(
                        Arc::clone(&config),
                        active_profile,
                        on_profiles_changed,
                    ) {
                        last_error = Some(error);
                    }
                }
                AppEvent::ProfilesChanged { apply } => {
                    if let Some(profile) = apply {
                        // Editing the active profile while enabled applies now.
                        // The controller lock serializes with any toggle in flight.
                        if let Err(error) =
                            spawn_operation(&controller, &proxy, Operation::Apply(profile))
                        {
                            last_error = Some(error);
                        } else {
                            return;
                        }
                    }
                    let (observed, config_now, error) = snapshot(&controller, watcher_active);
                    state = observed;
                    current = config_now;
                    if error.is_some() {
                        last_error = error;
                    }
                }
                AppEvent::MainSwitchReleased(clicked)
                | AppEvent::MenuSwitchSelected(clicked)
                | AppEvent::ProfileSelected(_, clicked) => {
                    if !gate.begin(clicked) {
                        return;
                    }
                    let retry_only = matches!(app_event, AppEvent::MenuSwitchSelected(_))
                        && state == ProxyState::Unavailable;
                    if !watcher_active {
                        match start_proxy_watcher(proxy.clone()) {
                            Ok(()) => watcher_active = true,
                            Err(error) => last_error = Some(error),
                        }
                    }
                    if retry_only {
                        gate.finish(Instant::now());
                        let (observed, config_now, error) = snapshot(&controller, watcher_active);
                        state = observed;
                        current = config_now;
                        last_error = error;
                    } else {
                        let operation = match &app_event {
                            AppEvent::ProfileSelected(index, _) => {
                                let profile = config
                                    .lock()
                                    .ok()
                                    .and_then(|config| config.proxy.profiles.get(*index).cloned());
                                match profile {
                                    Some(profile) => Operation::Apply(profile),
                                    None => {
                                        gate.finish(Instant::now());
                                        last_error = Some("所选代理配置已不存在".into());
                                        let profiles = profiles_of(&config);
                                        let _ = refresh_tray(
                                            &_keep_tray_alive,
                                            state,
                                            current.as_ref(),
                                            &profiles,
                                            last_error.as_deref(),
                                        );
                                        return;
                                    }
                                }
                            }
                            _ => Operation::Toggle,
                        };
                        match spawn_operation(&controller, &proxy, operation) {
                            Ok(()) => return,
                            Err(error) => {
                                gate.finish(Instant::now());
                                last_error = Some(error);
                            }
                        }
                    }
                }
                AppEvent::OperationFinished(result) => {
                    gate.finish(Instant::now());
                    // Read again on the UI thread: external changes may have occurred
                    // between the worker's verification and this event's delivery.
                    let operation_error = result.err().map(|error| error.to_string());
                    let (observed, config_now, error) = snapshot(&controller, watcher_active);
                    state = observed;
                    current = config_now;
                    last_error = error.or(operation_error);
                }
                AppEvent::ProxySettingsChanged => {
                    let (observed, config_now, error) = snapshot(&controller, watcher_active);
                    state = observed;
                    current = config_now;
                    last_error = error;
                }
                AppEvent::WatcherFailed(error) => {
                    watcher_active = false;
                    state = ProxyState::Unavailable;
                    last_error = Some(error);
                }
            }
            let profiles = profiles_of(&config);
            if let Err(error) = refresh_tray(
                &_keep_tray_alive,
                state,
                current.as_ref(),
                &profiles,
                last_error.as_deref(),
            ) {
                state = ProxyState::Unavailable;
                last_error = Some(format!("无法刷新托盘菜单：{error}"));
            }
        }
        if refresh_icon {
            let key = tray_icon_key(state);
            if key != current_icon && _keep_tray_alive.set_icon(Some(icons.get(key))).is_ok() {
                current_icon = key;
            }
        }
    });
}

fn profiles_of(config: &Arc<Mutex<Config>>) -> Vec<ProxyProfile> {
    config
        .lock()
        .map(|config| config.proxy.profiles.clone())
        .unwrap_or_default()
}

fn refresh_tray(
    tray: &tray_icon::TrayIcon,
    state: ProxyState,
    current: Option<&ProxyConfig>,
    profiles: &[ProxyProfile],
    error: Option<&str>,
) -> Result<(), String> {
    let _ = tray.set_tooltip(Some(status_label(state, profiles, current)));
    replace_menu(tray, state, current, profiles, error)
}
