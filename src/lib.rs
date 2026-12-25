//! SwitchBoard Windows manual proxy tray application.

pub mod proxy;

/// Starts the SwitchBoard application.
pub fn startup() -> Result<(), String> {
    #[cfg(windows)]
    windows_app::run()?;
    Ok(())
}

// Always compiled so the config model is unit-tested on every platform;
// on non-Windows it is otherwise unused.
#[cfg_attr(not(windows), allow(dead_code))]
mod tray_interaction;

#[cfg(windows)]
mod manager_window;
#[cfg(windows)]
mod windows_app;
