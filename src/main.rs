#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    if let Err(error) = switchboard::startup() {
        let message = format!("SwitchBoard 启动失败：{error}");
        #[cfg(windows)]
        show_startup_error(&message);
        #[cfg(not(windows))]
        eprintln!("{message}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn show_startup_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "SwitchBoard 启动失败"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // Both null-terminated strings remain alive until the dialog closes.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
