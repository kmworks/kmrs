//! Embeds the Windows icon and version resources into kmrs.exe.

fn main() {
    // Explorer, taskbar and tray icons all come from the exe's embedded resources;
    // without this kmrs.exe shows the stock application icon. manifest_optional
    // skips hosts without a resource compiler (local cross `cargo check`) instead
    // of failing the build over a cosmetic asset; windows-latest CI has rc.exe,
    // so a genuine compile error there still fails the release build.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=resources/windows/kmrs.rc");
        println!("cargo:rerun-if-changed=resources/windows/kmrs.ico");
        embed_resource::compile("resources/windows/kmrs.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
