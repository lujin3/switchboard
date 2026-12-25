// On Windows, startup() enters the tray event loop and never returns,
// so this test would hang `cargo test`. It only asserts the non-Windows
// no-op path; Windows startup is covered by running the app itself.
#[cfg(not(windows))]
#[test]
fn application_startup_returns_success() {
    assert_eq!(switchboard::startup(), Ok(()));
}
