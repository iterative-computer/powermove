//! The one Swift file (`src/rolling.swift`), as a library of its own.
use std::{env, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/rolling.swift");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = env::var("OUT_DIR").expect("OUT_DIR");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        _ => "x86_64",
    };
    let sdk = Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"]).output().expect("xcrun");
    let sdk = String::from_utf8(sdk.stdout).expect("the SDK's path").trim().to_owned();
    let built = Command::new("xcrun")
        .args(["--sdk", "macosx", "swiftc", "-parse-as-library", "-emit-library", "-static", "-O", "-module-name", "PMRolling"])
        .args(["-target", &format!("{arch}-apple-macos26.0"), "-sdk", &sdk])
        .arg("-module-cache-path").arg(Path::new(&out).join("modules"))
        .arg("-o").arg(Path::new(&out).join("libpm_rolling.a"))
        .arg("src/rolling.swift")
        .status()
        .expect("swiftc");
    assert!(built.success(), "src/rolling.swift doesn't build");
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=pm_rolling");
    // The system's own Swift; every macOS the app runs on has it.
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
}
