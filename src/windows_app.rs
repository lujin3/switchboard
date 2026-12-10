use crate::proxy::{ProxyBackend, ProxyConfig, ProxyController, ProxyState};
use crate::tray_interaction::{Config, MainSwitch, ToggleGate};
use std::{ffi::c_void, sync::Arc, thread, time::Instant};
use tao::{
    event::Event,
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    Networking::WinInet::{INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW},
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
const ERROR_ITEM_ID: &str = "proxy-error";
const TOGGLE_ITEM_ID: &str = "proxy-toggle";
const QUIT_ITEM_ID: &str = "quit";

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

enum AppEvent {
    Quit,
    MainSwitchReleased(Instant),
    MenuSwitchSelected(Instant),
    ToggleFinished(Result<ProxyState, crate::proxy::ProxyError>),
    ProxySettingsChanged,
    WatcherFailed(String),
}

#[derive(Default)]
struct WindowsProxyBackend;

impl ProxyBackend for WindowsProxyBackend {
    fn read(&self) -> Result<ProxyConfig, String> {
        let enabled = read_proxy_enabled()?;
        Ok(ProxyConfig {
            enabled,
            server: None,
            override_list: None,
            auto_config_url: None,
        })
    }

    fn write_enabled(&self, enabled: bool) -> Result<(), String> {
        write_proxy_enabled(enabled)?;
        let ok = unsafe {
            InternetSetOptionW(
                std::ptr::null_mut(),
                INTERNET_OPTION_SETTINGS_CHANGED,
                std::ptr::null(),
                0,
            )
        };
        if ok == 0 {
            eprintln!(
                "代理设置已写入，但未能通知 WinInet：{}",
                std::io::Error::last_os_error()
            );
        }
        // The registry value is authoritative. Its change notification also wakes
        // the watcher, so a WinInet broadcast failure does not undo the write.
        Ok(())
    }
}

fn read_proxy_enabled() -> Result<bool, String> {
    let subkey: Vec<u16> = INTERNET_SETTINGS.encode_utf16().chain(Some(0)).collect();
    Ok(read_dword(&subkey, PROXY_ENABLE)? != 0)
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
    if status == windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND {
        return Ok(0);
    }
    if status != 0 {
        return Err(format!("无法读取注册表项 {name}（错误码：{status}）"));
    }
    Ok(data)
}

fn write_proxy_enabled(enabled: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{REG_DWORD, RegSetKeyValueW};
    let subkey: Vec<u16> = INTERNET_SETTINGS.encode_utf16().chain(Some(0)).collect();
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

fn open_watcher_handles() -> Result<RegistryWatcherHandles, String> {
    let subkey: Vec<u16> = INTERNET_SETTINGS.encode_utf16().chain(Some(0)).collect();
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

fn replace_menu(
    tray: &tray_icon::TrayIcon,
    state: ProxyState,
    error: Option<&str>,
) -> Result<(), String> {
    let menu = Menu::new();
    let state_item = MenuItem::new(state.menu_label(), false, None);
    let toggle = MenuItem::with_id(TOGGLE_ITEM_ID, state.toggle_label(), true, None);
    menu.append_items(&[&state_item, &toggle])
        .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
    if let Some(message) = error {
        let error_item = MenuItem::with_id(ERROR_ITEM_ID, message, false, None);
        menu.append(&error_item)
            .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
    }
    let quit = MenuItem::with_id(QUIT_ITEM_ID, "退出", true, None);
    menu.append(&quit)
        .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
    tray.set_menu(Some(Box::new(menu)));
    Ok(())
}

pub fn run() -> Result<(), String> {
    let config = Config::load()?;
    let controller = Arc::new(ProxyController::new(Arc::new(WindowsProxyBackend)));
    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let watcher_error = start_proxy_watcher(proxy.clone()).err();
    let (mut initial, mut last_error) = match controller.read_state() {
        Ok(state) => (state, None),
        Err(error) => (ProxyState::Unavailable, Some(error.to_string())),
    };
    let mut watcher_active = watcher_error.is_none();
    if let Some(error) = watcher_error {
        initial = ProxyState::Unavailable;
        last_error = Some(error);
    }
    let menu = Menu::new();
    let toggle = MenuItem::with_id(TOGGLE_ITEM_ID, initial.toggle_label(), true, None);
    let quit = MenuItem::with_id(QUIT_ITEM_ID, "退出", true, None);
    let state_item = MenuItem::new(initial.menu_label(), false, None);
    menu.append_items(&[&state_item, &toggle])
        .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
    if let Some(message) = last_error.as_deref() {
        let error_item = MenuItem::with_id(ERROR_ITEM_ID, message, false, None);
        menu.append(&error_item)
            .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
    }
    menu.append(&quit)
        .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
    let icons = TrayIcons::load()?;
    let mut current_icon = tray_icon_key(initial);
    let tray = TrayIconBuilder::new()
        .with_icon(icons.get(current_icon))
        .with_menu_on_left_click(false)
        .with_tooltip(initial.menu_label())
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
            match config.tray.left_click {
                MainSwitch::Proxy => {
                    let _ =
                        proxy_for_click.send_event(AppEvent::MainSwitchReleased(Instant::now()));
                }
            }
        }
    }));
    let proxy_for_menu = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let action = match event.id.as_ref() {
            QUIT_ITEM_ID => AppEvent::Quit,
            TOGGLE_ITEM_ID => AppEvent::MenuSwitchSelected(Instant::now()),
            _ => return,
        };
        let _ = proxy_for_menu.send_event(action);
    }));
    let mut gate = ToggleGate::default();
    let mut state = initial;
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
                AppEvent::MainSwitchReleased(clicked) | AppEvent::MenuSwitchSelected(clicked) => {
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
                        match controller.read_state() {
                            Ok(observed) if watcher_active => {
                                state = observed;
                                last_error = None;
                            }
                            Ok(_) => state = ProxyState::Unavailable,
                            Err(error) => {
                                state = ProxyState::Unavailable;
                                last_error = Some(error.to_string());
                            }
                        }
                    } else {
                        let controller = Arc::clone(&controller);
                        let events = proxy.clone();
                        match thread::Builder::new()
                            .name("proxy-toggle".into())
                            .spawn(move || {
                                let result = controller.toggle();
                                let _ = events.send_event(AppEvent::ToggleFinished(result));
                            }) {
                            Ok(_) => return,
                            Err(error) => {
                                gate.finish(Instant::now());
                                last_error = Some(format!("无法启动切换线程：{error}"));
                            }
                        }
                    }
                }
                AppEvent::ToggleFinished(result) => {
                    gate.finish(Instant::now());
                    // Read again on the UI thread: external changes may have occurred
                    // between the worker's verification and this event's delivery.
                    last_error = result.err().map(|error| error.to_string());
                    state = controller.read_state().unwrap_or_else(|error| {
                        last_error = Some(error.to_string());
                        ProxyState::Unavailable
                    });
                }
                AppEvent::ProxySettingsChanged => match controller.read_state() {
                    Ok(observed) => {
                        state = if watcher_active {
                            observed
                        } else {
                            ProxyState::Unavailable
                        };
                        last_error = None;
                    }
                    Err(error) => {
                        state = ProxyState::Unavailable;
                        last_error = Some(error.to_string());
                    }
                },
                AppEvent::WatcherFailed(error) => {
                    watcher_active = false;
                    state = ProxyState::Unavailable;
                    last_error = Some(error);
                }
            }
            let _ = _keep_tray_alive.set_tooltip(Some(state.menu_label()));
            if let Err(error) = replace_menu(&_keep_tray_alive, state, last_error.as_deref()) {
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
