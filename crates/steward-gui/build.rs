//! Embeds the app icon in `steward-gui.exe`, so Explorer shows it and the window, which loads
//! icon resource 1, uses it in the title bar and the taskbar.

fn main() {
    println!("cargo:rerun-if-changed=steward-gui.rc");
    println!("cargo:rerun-if-changed=icons/steward.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("steward-gui.rc", embed_resource::NONE)
            .manifest_required()
            .expect("compile the icon resource (rc.exe from the Windows SDK)");
    }
}
