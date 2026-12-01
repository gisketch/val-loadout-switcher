fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/loadout.rc");
    println!("cargo:rerun-if-changed=assets/loadout.ico");

    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }

    // App + window icon (GPUI loads icon resource ID 1 for its windows).
    embed_resource::compile("assets/loadout.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();

    if target.ends_with("windows-gnu") {
        shadow_mingw_default_manifest();
    }
}

// On the MinGW (windows-gnu) toolchain, gcc links its own `default-manifest.o`, which
// collides with GPUI's manifest (PerMonitorV2 DPI awareness). Shadow it with an empty
// object so GPUI's manifest is the only one and the window stays sharp on high-DPI screens.
fn shadow_mingw_default_manifest() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("nomanifest");
    std::fs::create_dir_all(&out).unwrap();
    let src = out.join("empty.c");
    std::fs::write(&src, "").unwrap();
    let obj = out.join("default-manifest.o");
    let ok = std::process::Command::new("gcc")
        .args(["-c", "-x", "c"])
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg-bins=-B{}/", out.display());
    }
}
