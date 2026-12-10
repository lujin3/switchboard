//! SwitchBoard Windows manual proxy tray application.

/// Starts the SwitchBoard application.
///
pub mod proxy;

/// Starts the SwitchBoard application.
pub fn startup() -> Result<(), String> {
    #[cfg(windows)]
    windows_app::run()?;
    Ok(())
}

#[cfg(any(windows, test))]
mod tray_interaction;

#[cfg(windows)]
mod windows_app;
