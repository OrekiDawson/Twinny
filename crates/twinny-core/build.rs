fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var_os("CARGO_FEATURE_AGENT_LINK_LAN").is_none()
    {
        return;
    }
    const RESOURCE: &str = "windows/agent-link.rc";
    println!("cargo:rerun-if-changed={RESOURCE}");
    println!("cargo:rerun-if-changed=../../desktop/src-tauri/icons/icon.ico");
    let parts = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        "0",
    ];
    let version_number = format!("TWINNY_VERSION_NUMBER={}", parts.join(","));
    let version_text = format!("TWINNY_VERSION_TEXT=\"{}\"", parts.join("."));
    embed_resource::compile_for(
        RESOURCE,
        ["twinny-agent-link"],
        [&version_number, &version_text],
    )
    .manifest_required()
    .expect("embed Twinny LAN collaboration service metadata");
}
