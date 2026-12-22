//! Embeds `assets/vaultkey.ico` as the Windows executable icon so Explorer,
//! the taskbar and Alt-Tab have an icon even before the window is created.

fn main() {
    println!("cargo:rerun-if-changed=assets/vaultkey.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // rc.exe resolves relative paths against its own working directory, so
    // generate the .rc in OUT_DIR with an absolute path to the icon.
    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/vaultkey.ico");
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let rc = out_dir.join("vaultkey-icon.rc");
    std::fs::write(
        &rc,
        format!(
            "1 ICON DISCARDABLE \"{}\"\n",
            icon.display().to_string().replace('\\', "\\\\")
        ),
    )
    .expect("write the generated .rc");

    if embed_resource::compile(&rc, embed_resource::NONE) != embed_resource::CompilationResult::Ok {
        eprintln!("warning: failed to embed the Vaultkey icon resource");
    }
}
