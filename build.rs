fn main() {
    for file in [
        "switchboard.rc",
        "assets/app.ico",
        "assets/on.ico",
        "assets/off.ico",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_resource::compile_for("switchboard.rc", ["switchboard"], embed_resource::NONE)
            .manifest_required()
            .expect("无法嵌入 Windows 图标资源");
    }
}
