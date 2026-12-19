mod support;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use pm_agents::runtime::{self, Arch, Pin, Probe, Registry, Runtime};
use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use std::{
    fs,
    io::{self, Cursor, Read, Write},
    path::Path,
};
use support::Temp;
fn tar(name: &str, kind: u8, bytes: &[u8]) -> Vec<u8> {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000755\0");
    let size = format!("{:011o}\0", bytes.len());
    h[124..136].copy_from_slice(size.as_bytes());
    h[148..156].fill(b' ');
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    let sum = h.iter().map(|v| *v as u64).sum::<u64>();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut tar = h.to_vec();
    tar.extend(bytes);
    tar.resize(tar.len().div_ceil(512) * 512, 0);
    tar.extend([0u8; 1024]);
    let mut gz = GzEncoder::new(vec![], Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}
struct Fake {
    metadata: Value,
    archive: Vec<u8>,
    requests: Vec<String>,
}
impl Registry for Fake {
    fn metadata(&mut self, url: &str) -> io::Result<Value> {
        self.requests.push(url.into());
        Ok(self.metadata.clone())
    }
    fn download(&mut self, url: &str) -> io::Result<Box<dyn Read>> {
        self.requests.push(url.into());
        Ok(Box::new(Cursor::new(self.archive.clone())))
    }
}
struct Version(&'static str);
impl Probe for Version {
    fn version(&mut self, binary: &Path) -> io::Result<String> {
        assert!(fs::metadata(binary)?.is_file());
        Ok(self.0.into())
    }
}
fn fake(provider: Runtime, name: &str, kind: u8) -> (Pin, Fake) {
    let archive = tar(name, kind, b"synthetic native executable fixture");
    let integrity = format!("sha512-{}", STANDARD.encode(Sha512::digest(&archive)));
    let p = Pin {
        provider,
        arch: Arch::Arm64,
        version: "1.2.3".into(),
        integrity: integrity.clone(),
    };
    let f = Fake {
        metadata: json!({"version":p.package_version(),"dist":{"tarball":"https://registry.npmjs.org/synthetic.tgz","integrity":integrity}}),
        archive,
        requests: vec![],
    };
    (p, f)
}
#[test]
fn pinned_package_selection_matches_reviewed_archives() {
    let layout: Value = serde_json::from_str(include_str!("../fixtures/runtime-layout.json")).unwrap();
    for provider in [Runtime::Codex, Runtime::Claude] {
        for arch in [Arch::Arm64, Arch::X64] {
            let p = runtime::bundled_pin(provider, arch);
            assert!(
                p.registry_url()
                    .unwrap()
                    .starts_with("https://registry.npmjs.org/")
            );
            assert!(!p.registry_url().unwrap().contains("latest"));
            let url = p.registry_url().unwrap().replace("%2F", "/");
            assert!(layout["layouts"].as_array().unwrap().iter().any(|entry| {
                let Some((package, version)) = entry["package"].as_str().and_then(|s| s.rsplit_once('@')) else {
                    return false;
                };
                url.ends_with(&format!("/{package}/{version}")) && entry["integrity"] == p.integrity
            }), "{url} must have reviewed archive evidence");
            assert_eq!(
                STANDARD
                    .decode(p.integrity.strip_prefix("sha512-").unwrap())
                    .unwrap()
                    .len(),
                64
            );
        }
    }
}
#[test]
fn installer_verifies_then_atomically_activates_and_keeps_previous_versions() {
    let t = Temp::new();
    let root = t.0.join("runtimes");
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    let old = runtime::install_with(
        &root,
        "app-1",
        &p,
        &mut f,
        &mut Version("1.2.3 (Claude Code)"),
        &mut |_| true,
    )
    .unwrap();
    let next = runtime::install_with(
        &root,
        "app-1",
        &p,
        &mut f,
        &mut Version("1.2.3"),
        &mut |_| true,
    )
    .unwrap();
    assert_ne!(old, next);
    assert!(old.exists());
    assert_eq!(
        runtime::installed(&root, Runtime::Claude).unwrap(),
        Some(next)
    );
    assert!(f.requests.iter().all(|url| !url.contains("latest")));
}
#[test]
fn corrupt_download_cannot_replace_active_runtime() {
    let t = Temp::new();
    let root = t.0.join("runtimes");
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    let old = runtime::install_with(
        &root,
        "app",
        &p,
        &mut f,
        &mut Version("1.2.3"),
        &mut |_| true,
    )
    .unwrap();
    f.archive.push(1);
    assert!(
        runtime::install_with(
            &root,
            "app",
            &p,
            &mut f,
            &mut Version("1.2.3"),
            &mut |_| true
        )
        .is_err()
    );
    assert_eq!(
        runtime::installed(&root, Runtime::Claude).unwrap(),
        Some(old)
    );
}
#[test]
fn registry_checksum_substitution_is_rejected() {
    let t = Temp::new();
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    f.metadata["dist"]["integrity"] = json!("sha512-substituted");
    assert!(
        runtime::install_with(
            &t.0,
            "app",
            &p,
            &mut f,
            &mut Version("1.2.3"),
            &mut |_| true
        )
        .is_err()
    );
    assert_eq!(f.requests.len(), 1);
}
#[test]
fn registry_redirect_and_wrong_version_are_rejected() {
    for (key, value) in [
        ("tarball", "https://untrusted.invalid/file"),
        ("version", "1.2.4"),
    ] {
        let t = Temp::new();
        let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
        if key == "version" {
            f.metadata[key] = json!(value);
        } else {
            f.metadata["dist"][key] = json!(value);
        }
        assert!(
            runtime::install_with(
                &t.0,
                "app",
                &p,
                &mut f,
                &mut Version("1.2.3"),
                &mut |_| true
            )
            .is_err()
        );
    }
}
#[test]
fn archive_traversal_and_linked_binary_are_rejected() {
    for (name, kind) in [("package/../claude", b'0'), ("package/claude", b'2')] {
        let t = Temp::new();
        let (p, mut f) = fake(Runtime::Claude, name, kind);
        assert!(
            runtime::install_with(
                &t.0,
                "app",
                &p,
                &mut f,
                &mut Version("1.2.3"),
                &mut |_| true
            )
            .is_err()
        );
        assert!(!t.0.join("claude").exists());
    }
}
#[test]
fn executable_version_mismatch_does_not_activate() {
    let t = Temp::new();
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    assert!(
        runtime::install_with(
            &t.0,
            "app",
            &p,
            &mut f,
            &mut Version("9.9.9"),
            &mut |_| true
        )
        .is_err()
    );
    assert!(!t.0.join("claude").exists());
}
#[test]
fn codex_extracts_native_executable_without_node_launcher() {
    let t = Temp::new();
    let (p, mut f) = fake(
        Runtime::Codex,
        "package/vendor/aarch64-apple-darwin/bin/codex",
        b'0',
    );
    let binary = runtime::install_with(
        &t.0,
        "app",
        &p,
        &mut f,
        &mut Version("codex-cli 1.2.3"),
        &mut |_| true,
    )
    .unwrap();
    assert!(binary.ends_with("bin/codex"));
    assert_eq!(
        fs::read(binary).unwrap(),
        b"synthetic native executable fixture"
    );
    assert!(!t.0.join("bin/codex.js").exists());
}
#[test]
fn runtime_root_cannot_be_a_symlink() {
    use std::os::unix::fs::symlink;
    let t = Temp::new();
    let outside = t.0.join("outside");
    fs::create_dir(&outside).unwrap();
    let link = t.0.join("linked");
    symlink(&outside, &link).unwrap();
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    assert!(
        runtime::install_with(
            &link,
            "app",
            &p,
            &mut f,
            &mut Version("1.2.3"),
            &mut |_| true
        )
        .is_err()
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}
#[test]
fn codex_update_retains_helper_binary_and_resource_tree() {
    let t = Temp::new();
    let (p, mut f) = fake(
        Runtime::Codex,
        "package/vendor/aarch64-apple-darwin/bin/codex",
        b'0',
    );
    let mut body = vec![];
    for (name, data) in [
        (
            "package/vendor/aarch64-apple-darwin/bin/codex",
            b"main".as_slice(),
        ),
        (
            "package/vendor/aarch64-apple-darwin/bin/codex-code-mode-host",
            b"native helper".as_slice(),
        ),
        (
            "package/vendor/aarch64-apple-darwin/codex-path/rg",
            b"native search".as_slice(),
        ),
        (
            "package/vendor/aarch64-apple-darwin/codex-resources/runtime.json",
            b"{\"version\":1}".as_slice(),
        ),
        (
            "package/vendor/aarch64-apple-darwin/codex-resources/voice/model.bin",
            b"unused voice payload".as_slice(),
        ),
    ] {
        let archive = tar(name, b'0', data);
        let mut raw = vec![];
        flate2::read::GzDecoder::new(archive.as_slice())
            .read_to_end(&mut raw)
            .unwrap();
        raw.truncate(raw.len() - 1024);
        body.extend(raw);
    }
    body.extend([0; 1024]);
    let mut gz = GzEncoder::new(vec![], Compression::default());
    gz.write_all(&body).unwrap();
    f.archive = gz.finish().unwrap();
    let mut p = p;
    p.integrity = format!("sha512-{}", STANDARD.encode(Sha512::digest(&f.archive)));
    f.metadata["dist"]["integrity"] = json!(p.integrity);
    let binary = runtime::install_with(
        &t.0,
        "app",
        &p,
        &mut f,
        &mut Version("1.2.3"),
        &mut |_| true,
    )
    .unwrap();
    let root = binary.parent().unwrap().parent().unwrap();
    assert!(!root.join("package.tgz").exists());
    assert_eq!(
        fs::read(root.join("bin/codex-code-mode-host")).unwrap(),
        b"native helper"
    );
    assert_eq!(
        fs::read(root.join("codex-path/rg")).unwrap(),
        b"native search"
    );
    assert!(root.join("codex-resources/runtime.json").is_file());
    assert!(!root.join("codex-resources/voice").exists());
}
#[test]
fn pin_keyed_lookup_survives_app_updates_and_prunes_inactive_versions() {
    let t = Temp::new();
    let root = t.0.join("runtimes");
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    let first = runtime::install_with(
        &root,
        "app-1",
        &p,
        &mut f,
        &mut Version("1.2.3"),
        &mut |_| true,
    )
    .unwrap();
    let second = runtime::install_with(
        &root,
        "app-2",
        &p,
        &mut f,
        &mut Version("1.2.3"),
        &mut |_| true,
    )
    .unwrap();
    assert_eq!(
        runtime::candidate_for_pin(&root, &p).unwrap(),
        Some(second.clone())
    );
    let mut different = p.clone();
    different.version = "9.9.9".into();
    assert_eq!(runtime::candidate_for_pin(&root, &different).unwrap(), None);
    let removed = runtime::prune_inactive(&root, Runtime::Claude).unwrap();
    assert_eq!(removed, 1);
    assert!(!first.exists());
    assert!(second.exists());
}
/// A registry that says the archive's size, as npm's Content-Length does.
struct Sized(Fake);
impl Registry for Sized {
    fn metadata(&mut self, url: &str) -> io::Result<Value> {
        self.0.metadata(url)
    }
    fn download(&mut self, url: &str) -> io::Result<Box<dyn Read>> {
        self.0.download(url)
    }
    fn length(&mut self, _: &str) -> Option<u64> {
        Some(self.0.archive.len() as u64)
    }
}
#[test]
fn install_reports_bytes_against_the_total_then_verifies_and_installs() {
    let t = Temp::new();
    let (p, f) = fake(Runtime::Claude, "package/claude", b'0');
    let size = f.archive.len() as u64;
    let mut phases = vec![];
    runtime::install_with(
        &t.0,
        "app",
        &p,
        &mut Sized(f),
        &mut Version("1.2.3"),
        &mut |phase| {
            phases.push(phase);
            true
        },
    )
    .unwrap();
    use runtime::Phase::*;
    assert_eq!(
        phases.first(),
        Some(&Downloading {
            received: 0,
            total: Some(size)
        })
    );
    assert_eq!(
        phases[phases.len() - 3..],
        [
            Downloading {
                received: size,
                total: Some(size)
            },
            Verifying,
            Installing
        ]
    );
}
#[test]
fn a_cancelled_download_installs_nothing() {
    let t = Temp::new();
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    let error = runtime::install_with(
        &t.0,
        "app",
        &p,
        &mut f,
        &mut Version("1.2.3"),
        &mut |phase| !matches!(phase, runtime::Phase::Downloading { received, .. } if received > 0),
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!t.0.join("claude").exists());
    assert_eq!(fs::read_dir(t.0.join(".versions")).unwrap().count(), 0);
}
#[test]
fn a_corrupt_download_is_a_checksum_error() {
    let t = Temp::new();
    let (p, mut f) = fake(Runtime::Claude, "package/claude", b'0');
    let last = f.archive.len() - 1;
    f.archive[last] ^= 1;
    let error = runtime::install_with(
        &t.0,
        "app",
        &p,
        &mut f,
        &mut Version("1.2.3"),
        &mut |_| true,
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(!t.0.join("claude").exists());
}
#[test]
fn archive_size_reads_the_range_total_or_the_whole_length() {
    let ranged = "HTTP/2 302\r\ncontent-length: 12\r\nlocation: x\r\n\r\nHTTP/2 206\r\ncontent-length: 1\r\ncontent-range: bytes 0-0/181686834\r\n\r\n";
    assert_eq!(runtime::archive_size(ranged), Some(181_686_834));
    let whole = "HTTP/1.0 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 181686834\r\n\r\n";
    assert_eq!(runtime::archive_size(whole), Some(181_686_834));
    assert_eq!(runtime::archive_size("HTTP/2 200\r\n\r\n"), None);
}
