use crate::proxy::{ProxyBackend, ProxyConfig, ProxyController, ProxyState};
use std::{ffi::c_void, sync::Arc, thread};
use tao::{
    event::Event,
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
};
use tray_icon::{
    Icon, TrayIconBuilder,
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
    Menu(MenuEvent),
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
                "ProxyEnable was written, but WinInet notification failed: {}",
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
        return Err(format!("registry read failed for {name} (error {status})"));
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
        return Err(format!("registry write failed (error {status})"));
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
        return Err(format!("could not watch proxy settings (error {open})"));
    }
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    if event.is_null() {
        let error = std::io::Error::last_os_error();
        unsafe { RegCloseKey(key) };
        return Err(error.to_string());
    }

    Ok(RegistryWatcherHandles { key, event })
}

fn arm_watcher(handles: &RegistryWatcherHandles) -> Result<(), String> {
    let result = unsafe {
        RegNotifyChangeKeyValue(handles.key, 0, REG_NOTIFY_CHANGE_LAST_SET, handles.event, 1)
    };
    if result != 0 {
        return Err(format!("registry notification failed (error {result})"));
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
                    let _ = proxy.send_event(AppEvent::WatcherFailed(
                        "waiting for proxy changes failed".into(),
                    ));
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
        .map_err(|error| error.to_string())?;
    ready_rx.recv().map_err(|error| error.to_string())?
}

fn make_icon(state: ProxyState) -> Result<Icon, String> {
    let (r, g, b) = match state {
        ProxyState::Enabled => (55, 170, 95),
        ProxyState::Disabled => (125, 135, 150),
        ProxyState::Unavailable => (205, 145, 45),
    };
    let mut rgba = vec![0u8; 16 * 16 * 4];
    for y in 0..16 {
        for x in 0..16 {
            let dx = x as i32 - 7;
            let dy = y as i32 - 7;
            if dx * dx + dy * dy <= 45 {
                let i = (y * 16 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
    Icon::from_rgba(rgba, 16, 16).map_err(|error| error.to_string())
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
        .map_err(|error| error.to_string())?;
    if let Some(message) = error {
        let error_item = MenuItem::with_id(ERROR_ITEM_ID, message, false, None);
        menu.append(&error_item)
            .map_err(|error| error.to_string())?;
    }
    let quit = MenuItem::with_id(QUIT_ITEM_ID, "Quit", true, None);
    menu.append(&quit).map_err(|error| error.to_string())?;
    tray.set_menu(Some(Box::new(menu)));
    Ok(())
}

pub fn run() -> Result<(), String> {
    let backend = Arc::new(WindowsProxyBackend);
    let controller = ProxyController::new(backend);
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
    let quit = MenuItem::with_id(QUIT_ITEM_ID, "Quit", true, None);
    let state_item = MenuItem::new(initial.menu_label(), false, None);
    menu.append_items(&[&state_item, &toggle])
        .map_err(|error| error.to_string())?;
    if let Some(message) = last_error.as_deref() {
        let error_item = MenuItem::with_id(ERROR_ITEM_ID, message, false, None);
        menu.append(&error_item)
            .map_err(|error| error.to_string())?;
    }
    menu.append(&quit).map_err(|error| error.to_string())?;
    let tray = TrayIconBuilder::new()
        .with_icon(make_icon(initial)?)
        .with_tooltip("SwitchBoard")
        .with_menu(Box::new(menu))
        .build()
        .map_err(|error| error.to_string())?;

    let proxy_for_menu = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event| {
        let _ = proxy_for_menu.send_event(AppEvent::Menu(event));
    }));
    let mut state = initial;
    let _keep_tray_alive = tray;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::UserEvent(app_event) = event {
            match app_event {
                AppEvent::Menu(menu_event) if menu_event.id.as_ref() == QUIT_ITEM_ID => {
                    *control_flow = ControlFlow::Exit;
                    return;
                }
                AppEvent::Menu(menu_event) if menu_event.id.as_ref() == TOGGLE_ITEM_ID => {
                    if !watcher_active {
                        match start_proxy_watcher(proxy.clone()) {
                            Ok(()) => watcher_active = true,
                            Err(error) => last_error = Some(error),
                        }
                    }
                    if state == ProxyState::Unavailable {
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
                        match controller.toggle() {
                            Ok(observed) => {
                                state = observed;
                                last_error = None;
                            }
                            Err(error) => {
                                last_error = Some(error.to_string());
                                state = controller.read_state().unwrap_or(ProxyState::Unavailable);
                            }
                        }
                    }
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
                _ => return,
            }
            let _ = make_icon(state).and_then(|icon| {
                _keep_tray_alive
                    .set_icon(Some(icon))
                    .map_err(|e| e.to_string())
            });
            if let Err(error) = replace_menu(&_keep_tray_alive, state, last_error.as_deref()) {
                state = ProxyState::Unavailable;
                last_error = Some(format!("could not refresh tray menu: {error}"));
            }
        }
    });
}
