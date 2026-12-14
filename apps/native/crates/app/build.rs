fn main() {
    // The commit telemetry reports as `build`: the release build sets it;
    // development builds read "dev".
    println!("cargo:rerun-if-env-changed=PM_BUILD_COMMIT");
    let commit = std::env::var("PM_BUILD_COMMIT").unwrap_or_else(|_| "dev".into());
    println!("cargo:rustc-env=PM_BUILD_COMMIT={commit}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        compile_versions_popover();
        println!("cargo:rustc-link-arg=-mmacosx-version-min=26.0");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        // Link arguments on pm-studio itself do not propagate through every
        // intermediate Rust crate to this executable. Keep an explicit dev
        // OIDN install discoverable; packaging relocates it to Frameworks.
        println!("cargo:rerun-if-env-changed=OIDN_DIR");
        if let Some(dir) = std::env::var_os("OIDN_DIR") {
            println!(
                "cargo:rustc-link-arg=-Wl,-rpath,{}",
                std::path::PathBuf::from(dir).join("lib").display()
            );
        }
        println!("cargo:rerun-if-env-changed=PM_FFMPEG_DIR");
        if let Some(dir) = std::env::var_os("PM_FFMPEG_DIR") {
            println!(
                "cargo:rustc-link-arg=-Wl,-rpath,{}",
                std::path::PathBuf::from(dir).join("lib").display()
            );
        }
    }
}

fn compile_versions_popover() {
    use std::{env, path::PathBuf, process::Command};
    let source = "src/VersionsPopover.swift";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("VersionsPopover.o");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let status = Command::new("xcrun")
        .args([
            "swiftc",
            "-parse-as-library",
            "-O",
            "-target",
            &format!("{arch}-apple-macosx26.0"),
            "-emit-object",
            source,
            "-o",
        ])
        .arg(&object)
        .status()
        .expect("Swift compiler is required for the native versions popover");
    assert!(
        status.success(),
        "failed to compile the native versions popover"
    );
    let sdk = Command::new("xcrun")
        .arg("--show-sdk-path")
        .output()
        .unwrap();
    let sdk = String::from_utf8(sdk.stdout).unwrap();
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        sdk.trim()
    );
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    println!("cargo:rustc-link-arg={}", object.display());
}
