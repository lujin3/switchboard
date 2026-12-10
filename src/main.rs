fn main() {
    if let Err(error) = switchboard::startup() {
        eprintln!("SwitchBoard failed to start: {error}");
        std::process::exit(1);
    }
}
