use pm_native_migrate::library_media::DiskMediaRecord;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn record(source: Value) -> Value {
    let mut record = json!({"key":"media:synthetic","revision":"r1","type":"video/quicktime",
        "size":3,"mtime":1,"sha256":format!("{:x}", Sha256::digest(b"abc")),"future":{"keep":true}});
    record
        .as_object_mut()
        .unwrap()
        .extend(source.as_object().unwrap().clone());
    record
}
#[test]
fn source_links_decode_without_dereferencing_offline_sources_and_keep_unknown_fields() {
    let t = tempfile::tempdir().unwrap();
    let raw = record(json!({"sourcePath":"/synthetic/offline.mov"}));
    let decoded = DiskMediaRecord::decode(raw.clone(), t.path()).unwrap();
    assert_eq!(decoded.raw, raw);
    assert!(decoded.owned_path.is_none());
    for change in [
        json!({"file":"../outside.mov"}),
        json!({"sourcePath":"relative.mov"}),
        json!({"sourcePath":"/synthetic/offline.mov","file":"x"}),
        json!({"size":9007199254740992u64}),
    ] {
        assert!(DiskMediaRecord::decode(record(change), t.path()).is_err());
    }
}
