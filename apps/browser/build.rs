//! Windows: link the Visual C++ runtime statically but keep the Universal CRT, which ships
//! with Windows 10 and 11, as a DLL ("hybrid CRT"). The exe then needs nothing installed
//! besides the WebView2 runtime, which Windows 10 and 11 already have.

//!
//! Windows also gets the icon, version details and an application manifest (Windows 10
//! and 11, per-monitor DPI, long paths) built into the exe.

use std::path::PathBuf;

/// Builds `res/browser.rc` into the exe, with this version filled in.
fn resources() {
    for file in ["res/browser.rc", "res/browser.manifest", "res/icon.ico"] {
        println!("cargo:rerun-if-changed={file}");
    }
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default()).join("res");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts: Vec<String> = version
        .split(['.', '-'])
        .take(3)
        .map(|part| part.parse::<u16>().unwrap_or(0).to_string())
        .collect();
    parts.resize(4, "0".into());
    let rc = std::fs::read_to_string(dir.join("browser.rc"))
        .unwrap_or_default()
        .replace("VERSION_COMMA", &parts.join(","))
        .replace("VERSION_TEXT", &format!("\"{version}\""))
        .replace("\"icon.ico\"", &format!("{:?}", dir.join("icon.ico")))
        .replace(
            "\"browser.manifest\"",
            &format!("{:?}", dir.join("browser.manifest")),
        );
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default()).join("browser.rc");
    if let Err(error) = std::fs::write(&out, rc) {
        println!("cargo:warning=writing {}: {error}", out.display());
        return;
    }
    if let Err(error) = embed_resource::compile(&out, embed_resource::NONE).manifest_optional() {
        // CI must build the real thing; a cross build on another OS may lack a resource
        // compiler and can do without the icon.
        if std::env::var_os("CI").is_some() {
            panic!("building the Windows resources: {error}");
        }
        println!("cargo:warning=no icon or version details: {error}");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // A cross build from another OS has no Windows resource compiler; skip the icon there.
    let windows_host = std::env::var("HOST").is_ok_and(|host| host.contains("windows"));
    if windows_host && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        resources();
    }
    let windows_msvc = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let static_crt = std::env::var("CARGO_CFG_TARGET_FEATURE")
        .is_ok_and(|features| features.split(',').any(|f| f == "crt-static"));
    if !(windows_msvc && static_crt) {
        return;
    }
    for lib in [
        "libvcruntimed.lib",
        "vcruntime.lib",
        "vcruntimed.lib",
        "libcmtd.lib",
        "msvcrt.lib",
        "msvcrtd.lib",
        "libucrt.lib",
        "libucrtd.lib",
    ] {
        println!("cargo:rustc-link-arg-bins=/NODEFAULTLIB:{lib}");
    }
    for lib in ["libcmt.lib", "libvcruntime.lib", "ucrt.lib"] {
        println!("cargo:rustc-link-arg-bins=/DEFAULTLIB:{lib}");
    }
}
