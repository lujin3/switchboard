#[test]
fn application_startup_returns_success() {
    assert_eq!(switchboard::startup(), Ok(()));
}
