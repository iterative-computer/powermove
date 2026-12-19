use std::path::PathBuf;

pub fn corpus() -> PathBuf {
    let d = std::env::var_os("PM_MEDIA_CORPUS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap())
                .join("Library/Caches/powermove-engine/media-corpus")
        });
    assert!(
        d.is_dir(),
        "run engine/crates/pm-media/tests/corpus/gen.sh first"
    );
    d
}
