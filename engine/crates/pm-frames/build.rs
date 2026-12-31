fn main() {
    // Find Powermove's FFmpeg in the build pm-media linked against.
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(dir) = std::env::var_os("DEP_PM_MEDIA_NATIVE_FFMPEG_LIB") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", dir.display());
    }
}
