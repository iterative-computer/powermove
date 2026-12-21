//! Synthetic public fixtures only. Signing seed below is deliberately public
//! test material and never used as a distribution/publisher credential.
use ed25519_dalek::{Signer, SigningKey};
use flate2::{Compression, write::GzEncoder};
use pm_store_host::{
    Error, Result,
    artifact::*,
    identity::*,
    install::*,
    permission::*,
    view::*,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, io::Cursor};

fn hash(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn id(s: &str) -> ExtensionId {
    ExtensionId::new(s).unwrap()
}
fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}
fn trust() -> TrustStore {
    let mut t = TrustStore::default();
    t.trust(
        "publisher".into(),
        "test-key".into(),
        signing_key().verifying_key(),
    )
    .unwrap();
    t
}
fn pack(entries: &[(String, Vec<u8>, u8)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (path, data, kind) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o644);
        h.set_size(data.len() as u64);
        h.set_entry_type(tar::EntryType::new(*kind));
        let raw = h.as_mut_bytes();
        raw[..100].fill(0);
        raw[..path.len()].copy_from_slice(path.as_bytes());
        if *kind == b'2' {
            h.set_link_name("target").unwrap();
        }
        h.set_cksum();
        tar.append(&h, Cursor::new(data)).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}
fn sign(s: ReleaseStatement) -> SignedRelease {
    let signature = signing_key()
        .sign(&s.signing_bytes().unwrap())
        .to_bytes()
        .to_vec();
    SignedRelease {
        statement: s,
        signature,
    }
}
fn from_entries(entries: &[(String, Vec<u8>, u8)]) -> (SignedRelease, Vec<u8>) {
    let bytes = pack(entries);
    let files = entries
        .iter()
        .map(|(p, d, _)| {
            (
                p.clone(),
                FileSeal {
                    sha256: hash(d),
                    bytes: d.len() as u64,
                },
            )
        })
        .collect();
    (
        sign(ReleaseStatement {
            format: 1,
            key_id: "test-key".into(),
            publisher: "publisher".into(),
            extension: id("sample-ext"),
            release_id: "release-1".into(),
            archive_sha256: hash(&bytes),
            files,
        }),
        bytes,
    )
}
fn entries(version: &str, perms: &[Permission]) -> Vec<(String, Vec<u8>, u8)> {
    vec![
        (
            "manifest.json".into(),
            serde_json::to_vec(&json!({"id":"sample-ext", "version":version,
        "apiVersion":3, "permissions":perms, "contributes":{"panels":[]}, "future":{"opaque":42}}))
            .unwrap(),
            b'0',
        ),
        ("index.js".into(), b"export default () => 42".to_vec(), b'0'),
    ]
}
fn fixture(version: &str, perms: &[Permission]) -> (SignedRelease, Vec<u8>) {
    from_entries(&entries(version, perms))
}
fn verified(version: &str, perms: &[Permission]) -> VerifiedRelease {
    let (s, b) = fixture(version, perms);
    verify(&s, &b, &trust(), Limits::default()).unwrap()
}
fn installed(perms: &[Permission]) -> (MemoryKernel, tempfile::TempDir, FileArtifacts) {
    let mut k = MemoryKernel::default();
    let dir = tempfile::tempdir().unwrap();
    let mut a = FileArtifacts::new(dir.path()).unwrap();
    install(
        &mut k,
        &mut a,
        "test-profile",
        &verified("1.0.0", perms),
        None,
    )
    .unwrap();
    (k, dir, a)
}
fn state(k: &impl StoreKernel) -> ExtensionState {
    k.load(&id("sample-ext")).unwrap().unwrap()
}
fn grant(k: &mut impl StoreKernel, p: Permission) {
    let mut next = state(k);
    let rev = next.revision;
    let publisher = next.active.as_ref().unwrap().publisher.clone();
    let release = next.active.as_ref().unwrap().release_id.clone();
    let perms: Vec<_> = next.active.as_ref().unwrap().manifest.permissions.iter().copied().collect();
    assert!(perms.contains(&p));
    for perm in perms {
        next.permissions.entry(perm).or_insert(PermissionDecision {
            publisher: publisher.clone(),
            decision: Decision::Allow,
            release: (perm == Permission::FullAccess).then(|| release.clone()),
        });
    }
    next.revision += 1;
    k.compare_exchange(&id("sample-ext"), Some(rev), &next).unwrap();
}

#[test]
fn identity_stable_and_profile_scoped() {
    let a = DataStoreIdentity::new("profile-a", id("sample-ext")).unwrap();
    assert_eq!(
        a,
        DataStoreIdentity::new("profile-a", id("sample-ext")).unwrap()
    );
    assert_ne!(
        a.key,
        DataStoreIdentity::new("profile-b", id("sample-ext"))
            .unwrap()
            .key
    );
    assert_ne!(
        a.key,
        DataStoreIdentity::new("profile-a", id("other-ext"))
            .unwrap()
            .key
    );
    assert_eq!(a.kernel_storage_key(), "ext.sample-ext");
    assert_eq!(a.webkit_uuid().unwrap().len(), 36);
}

#[test]
fn platform_session_requires_persisted_decisions_and_rechecks_revocation() {
    use pm_store_host::adapter::StoreSession;
    let (mut kernel, _dir, _artifacts) = installed(&[Permission::ProjectWrite]);
    assert!(matches!(
        StoreSession::admit(&kernel, &id("sample-ext")),
        Err(Error::Denied)
    ));
    grant(&mut kernel, Permission::ProjectWrite);
    let session = StoreSession::admit(&kernel, &id("sample-ext")).unwrap();
    let mut policy = MethodPolicy::default();
    policy
        .register("edit.apply".into(), [Permission::ProjectWrite].into())
        .unwrap();
    session.authorize(&kernel, &policy, "edit.apply").unwrap();
    assert_eq!(
        session.authorize(&kernel, &policy, "unknown"),
        Err(Error::Denied)
    );
    let write = |kernel: &mut MemoryKernel, change: &dyn Fn(&mut ExtensionState)| {
        let mut next = state(kernel);
        let revision = next.revision;
        next.revision += 1;
        change(&mut next);
        kernel
            .compare_exchange(&id("sample-ext"), Some(revision), &next)
            .unwrap();
    };
    // A state write that leaves the install as it was admitted keeps the
    // session: the revision is not its identity.
    write(&mut kernel, &|_| {});
    session.authorize(&kernel, &policy, "edit.apply").unwrap();
    // A Deny is read on the next call.
    write(&mut kernel, &|next| {
        next.permissions
            .get_mut(&Permission::ProjectWrite)
            .unwrap()
            .decision = Decision::Deny;
    });
    assert_eq!(
        session.authorize(&kernel, &policy, "edit.apply"),
        Err(Error::Denied)
    );
    // Missing decisions fail closed.
    write(&mut kernel, &|next| next.permissions.clear());
    assert_eq!(
        session.authorize(&kernel, &policy, "edit.apply"),
        Err(Error::Denied)
    );
    assert!(matches!(
        StoreSession::admit(&kernel, &id("sample-ext")),
        Err(Error::Denied)
    ));
    // Another publisher or release is another install.
    for change in [
        &|next: &mut ExtensionState| {
            next.active.as_mut().unwrap().publisher = "someone-else".into()
        },
        &|next: &mut ExtensionState| next.active.as_mut().unwrap().release_id = "another".into(),
    ] as [&dyn Fn(&mut ExtensionState); 2]
    {
        let before = state(&kernel);
        write(&mut kernel, change);
        assert_eq!(
            session.authorize(&kernel, &policy, "unknown"),
            Err(Error::Stale)
        );
        write(&mut kernel, &|next| {
            next.active = before.active.clone();
        });
    }
    write(&mut kernel, &|next| {
        next.permissions.insert(
            Permission::ProjectWrite,
            PermissionDecision {
                publisher: next.active.as_ref().unwrap().publisher.clone(),
                decision: Decision::Deny,
                release: None,
            },
        );
    });
    let denied = StoreSession::admit(&kernel, &id("sample-ext")).unwrap();
    assert!(!denied.grants.contains(&Permission::ProjectWrite));
    assert_eq!(
        denied.authorize(&kernel, &policy, "edit.apply"),
        Err(Error::Denied)
    );
}

#[test]
fn platform_session_never_routes_full_access_into_isolated_store() {
    use pm_store_host::adapter::StoreSession;
    let (mut kernel, _dir, _artifacts) = installed(&[Permission::FullAccess]);
    assert!(matches!(
        StoreSession::admit(&kernel, &id("sample-ext")),
        Err(Error::Invalid("full access requires trusted realm"))
    ));
    grant(&mut kernel, Permission::FullAccess);
    assert!(matches!(
        StoreSession::admit(&kernel, &id("sample-ext")),
        Err(Error::Invalid("full access requires trusted realm"))
    ));
}
#[test]
fn identity_rejects_unsafe_ids_including_deserialization() {
    for s in [
        "a",
        "../escape",
        "A-b",
        "abc_def",
        "a/b",
        "a.b",
        "a\0b",
        "-aa",
        "ünicode",
    ] {
        assert!(ExtensionId::new(s).is_err());
        assert!(serde_json::from_value::<ExtensionId>(json!(s)).is_err());
    }
    assert!(ExtensionId::new("a".repeat(65)).is_err());
    assert!(ExtensionId::new("a".repeat(64)).is_ok());
    assert!(DataStoreIdentity::new("", id("abc")).is_err());
}
#[test]
fn webkit_uuid_rejects_corrupt_keys_without_panicking() {
    let mut d = DataStoreIdentity::new("p", id("abc")).unwrap();
    for bad in ["x".repeat(64), "a".repeat(63), "é".repeat(32)] {
        d.key = bad;
        assert!(d.webkit_uuid().is_err());
    }
}
#[test]
fn verifies_signed_bytes_inventory_and_opaque_manifest() {
    let v = verified("1.0.0", &[Permission::Assets]);
    assert_eq!(v.file("index.js").unwrap(), b"export default () => 42");
    assert_eq!(v.manifest().extra["future"], json!({"opaque":42}));
    assert!(v.manifest().permissions.contains(&Permission::Assets));
}
#[test]
fn all_legacy_api_versions_are_admitted() {
    for api in 1..=4 {
        let mut e = entries("1.0.0", &[]);
        let mut m: Value = serde_json::from_slice(&e[0].1).unwrap();
        m["apiVersion"] = json!(api);
        e[0].1 = serde_json::to_vec(&m).unwrap();
        let (s, b) = from_entries(&e);
        assert_eq!(
            verify(&s, &b, &trust(), Limits::default())
                .unwrap()
                .manifest()
                .api_version,
            api
        );
    }
}
#[test]
fn rejects_tampered_archive() {
    let (s, mut b) = fixture("1.0.0", &[]);
    b[12] ^= 1;
    assert_eq!(
        verify(&s, &b, &trust(), Limits::default()).unwrap_err(),
        Error::Integrity("archive hash")
    );
}
#[test]
fn rejects_bad_signature_and_modified_metadata() {
    let (mut s, b) = fixture("1.0.0", &[]);
    s.statement.release_id = "attacker".into();
    assert!(verify(&s, &b, &trust(), Limits::default()).is_err());
    s.signature.clear();
    assert!(verify(&s, &b, &trust(), Limits::default()).is_err());
}
#[test]
fn unknown_and_other_publisher_keys_fail() {
    let (s, b) = fixture("1.0.0", &[]);
    let mut t = TrustStore::default();
    assert!(verify(&s, &b, &t, Limits::default()).is_err());
    t.trust(
        "other".into(),
        "test-key".into(),
        signing_key().verifying_key(),
    )
    .unwrap();
    assert!(verify(&s, &b, &t, Limits::default()).is_err());
}
#[test]
fn refuses_duplicate_trust_key_replacement() {
    let mut t = trust();
    assert!(
        t.trust(
            "publisher".into(),
            "test-key".into(),
            SigningKey::from_bytes(&[8; 32]).verifying_key()
        )
        .is_err()
    );
}
#[test]
fn rejects_wrong_file_hash_and_length() {
    let (s, b) = fixture("1.0.0", &[]);
    for wrong_size in [true, false] {
        let mut s = s.statement.clone();
        let seal = s.files.get_mut("index.js").unwrap();
        if wrong_size {
            seal.bytes += 1;
        } else {
            seal.sha256 = "a".repeat(64);
        }
        assert!(verify(&sign(s), &b, &trust(), Limits::default()).is_err());
    }
}
#[test]
fn rejects_missing_and_unlisted_files() {
    let (s, b) = fixture("1.0.0", &[]);
    let mut stmt = s.statement.clone();
    stmt.files.remove("index.js");
    assert!(verify(&sign(stmt), &b, &trust(), Limits::default()).is_err());
    let mut stmt = s.statement;
    stmt.files.insert(
        "missing.js".into(),
        FileSeal {
            sha256: hash(b""),
            bytes: 0,
        },
    );
    assert!(verify(&sign(stmt), &b, &trust(), Limits::default()).is_err());
}
#[test]
fn rejects_duplicate_archive_entries() {
    let mut e = entries("1.0.0", &[]);
    e.push(e[1].clone());
    let (s, b) = from_entries(&e);
    assert!(verify(&s, &b, &trust(), Limits::default()).is_err());
}
#[test]
fn rejects_traversal_hidden_absolute_and_windows_paths() {
    for path in [
        "../bad",
        "/absolute",
        "dir/../bad",
        "dir//bad",
        "dir/.hidden",
        "dir\\bad",
        "C:bad",
        "dir/line\nbreak",
    ] {
        let mut e = entries("1.0.0", &[]);
        e[1].0 = path.into();
        let (s, b) = from_entries(&e);
        assert!(
            verify(&s, &b, &trust(), Limits::default()).is_err(),
            "{path}"
        );
    }
}
#[test]
fn rejects_links_directories_and_special_entries() {
    for kind in [b'1', b'2', b'3', b'5', b'6'] {
        let mut e = entries("1.0.0", &[]);
        e[1].2 = kind;
        e[1].1.clear();
        let (s, b) = from_entries(&e);
        assert!(verify(&s, &b, &trust(), Limits::default()).is_err());
    }
}
#[test]
fn rejects_wrong_manifest_identity_and_invalid_permissions() {
    for m in [
        json!({"id":"other-ext","version":"1.0.0"}),
        json!({"id":"sample-ext","version":"1","permissions":["made-up"]}),
        json!({"id":"sample-ext","version":"1","apiVersion":99}),
        json!({"id":"sample-ext","version":""}),
    ] {
        let mut e = entries("1.0.0", &[]);
        e[0].1 = serde_json::to_vec(&m).unwrap();
        let (s, b) = from_entries(&e);
        assert!(verify(&s, &b, &trust(), Limits::default()).is_err());
    }
}
#[test]
fn rejects_missing_manifest_and_corrupt_json() {
    for e in [
        vec![("index.js".into(), vec![], b'0')],
        vec![("manifest.json".into(), b"{".to_vec(), b'0')],
    ] {
        let (s, b) = from_entries(&e);
        assert!(verify(&s, &b, &trust(), Limits::default()).is_err());
    }
}
#[test]
fn enforces_archive_expansion_inventory_and_manifest_budgets() {
    let (s, b) = fixture("1.0.0", &[]);
    for limits in [
        Limits {
            archive_bytes: 1,
            ..Limits::default()
        },
        Limits {
            expanded_bytes: 1,
            ..Limits::default()
        },
        Limits {
            files: 1,
            ..Limits::default()
        },
        Limits {
            manifest_bytes: 1,
            ..Limits::default()
        },
    ] {
        assert!(verify(&s, &b, &trust(), limits).is_err());
    }
}
#[test]
fn rejects_signed_decompression_bomb() {
    let (s, _) = fixture("1.0.0", &[]);
    let b = pack(&[("index.js".into(), vec![0; 100_000], b'0')]);
    let mut stmt = s.statement;
    stmt.archive_sha256 = hash(&b);
    let limits = Limits {
        expanded_bytes: 1000,
        files: 2,
        ..Limits::default()
    };
    assert_eq!(
        verify(&sign(stmt), &b, &trust(), limits).unwrap_err(),
        Error::Invalid("decompression budget")
    );
}
#[test]
fn gzip_checksum_corruption_is_not_ignored_after_tar_end() {
    let (s, mut b) = fixture("1.0.0", &[]);
    let n = b.len();
    b[n - 8] ^= 1;
    let mut stmt = s.statement;
    stmt.archive_sha256 = hash(&b);
    assert!(verify(&sign(stmt), &b, &trust(), Limits::default()).is_err());
}
#[test]
fn immutable_artifacts_are_verified_and_reopened() {
    let dir = tempfile::tempdir().unwrap();
    let v = verified("1.0.0", &[]);
    let digest = v.statement().archive_sha256.clone();
    {
        let mut a = FileArtifacts::new(dir.path()).unwrap();
        a.preserve(&v).unwrap();
        a.preserve(&v).unwrap();
    }
    let a = FileArtifacts::new(dir.path()).unwrap();
    assert_eq!(hash(&a.read(&digest, 1 << 20).unwrap()), digest);
    assert_eq!(
        fs::read_dir(dir.path().join(".staging")).unwrap().count(),
        2
    );
}
#[test]
fn corrupt_existing_artifact_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = FileArtifacts::new(dir.path()).unwrap();
    let v = verified("1.0.0", &[]);
    let path = a.object_path(&v.statement().archive_sha256).unwrap();
    fs::write(&path, b"corrupt").unwrap();
    assert!(a.preserve(&v).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"corrupt");
}
#[test]
fn artifact_reads_refuse_unsafe_hashes_and_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = FileArtifacts::new(dir.path()).unwrap();
    let v = verified("1.0.0", &[]);
    assert!(a.object_path("../secret").is_err());
    a.preserve(&v).unwrap();
    assert!(a.read(&v.statement().archive_sha256, 1).is_err());
}
#[test]
fn install_update_and_uninstall_keep_identity_and_all_versions() {
    let (mut k, _dir, mut a) = installed(&[]);
    let original = state(&k).data_store;
    assert_eq!(
        install(
            &mut k,
            &mut a,
            "test-profile",
            &verified("2.0.0", &[]),
            Some(1)
        )
        .unwrap(),
        InstallOutcome::Activated { revision: 2 }
    );
    assert_eq!(state(&k).archives.len(), 1);
    assert_eq!(state(&k).archives[0].release.manifest.version, "1.0.0");
    assert_eq!(uninstall(&mut k, &id("sample-ext"), 2).unwrap(), 3);
    let s = state(&k);
    assert_eq!(s.data_store, original);
    assert_eq!(s.data_status, DataStoreStatus::Archived);
    assert!(s.active.is_none());
    assert_eq!(s.archives.len(), 2);
}
#[test]
fn failed_commit_leaves_active_and_preserves_candidate_bytes() {
    let (mut k, _dir, mut a) = installed(&[]);
    let before = state(&k);
    k.fail_next_commit = true;
    let v = verified("2.0.0", &[]);
    assert!(install(&mut k, &mut a, "test-profile", &v, Some(1)).is_err());
    assert_eq!(state(&k), before);
    assert!(a.read(&v.statement().archive_sha256, 1 << 20).is_ok());
}
#[test]
fn failed_artifact_write_leaves_kernel_unchanged() {
    struct Broken;
    impl ArtifactStore for Broken {
        fn preserve(&mut self, _: &VerifiedRelease) -> Result<()> {
            Err(Error::Io("disk full".into()))
        }
    }
    let (mut k, _dir, _a) = installed(&[]);
    let before = state(&k);
    assert!(
        install(
            &mut k,
            &mut Broken,
            "test-profile",
            &verified("2.0.0", &[]),
            Some(1)
        )
        .is_err()
    );
    assert_eq!(state(&k), before);
}
#[test]
fn stale_operations_cannot_overwrite_a_newer_install() {
    let (mut k, _dir, mut a) = installed(&[]);
    for expected in [None, Some(0), Some(2)] {
        assert_eq!(
            install(
                &mut k,
                &mut a,
                "test-profile",
                &verified("2.0.0", &[]),
                expected
            )
            .unwrap_err(),
            Error::Conflict
        );
    }
    assert_eq!(
        uninstall(&mut k, &id("sample-ext"), 0).unwrap_err(),
        Error::Conflict
    );
    assert_eq!(state(&k).revision, 1);
}
#[test]
fn cannot_change_profile_or_publisher_through_update() {
    let (mut k, _dir, mut a) = installed(&[]);
    assert!(
        install(
            &mut k,
            &mut a,
            "wrong-profile",
            &verified("2.0.0", &[]),
            Some(1)
        )
        .is_err()
    );
    let (s, b) = fixture("2.0.0", &[]);
    let mut stmt = s.statement;
    stmt.publisher = "other".into();
    let mut t = trust();
    t.trust(
        "other".into(),
        "test-key".into(),
        signing_key().verifying_key(),
    )
    .unwrap();
    let v = verify(&sign(stmt), &b, &t, Limits::default()).unwrap();
    assert_eq!(
        install(&mut k, &mut a, "test-profile", &v, Some(1)).unwrap_err(),
        Error::Denied
    );
    uninstall(&mut k, &id("sample-ext"), 1).unwrap();
    assert_eq!(
        install(&mut k, &mut a, "test-profile", &v, Some(2)).unwrap_err(),
        Error::Denied
    );
}
#[test]
fn replace_publisher_switches_identity_and_clears_previous_permissions() {
    let (mut k, _dir, mut a) = installed(&[Permission::Network]);
    grant(&mut k, Permission::Network);
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::Network).unwrap(),
        Admission::Granted
    );
    let rev = state(&k).revision;
    let (s, b) = fixture("1.0.0", &[Permission::Network]);
    let mut stmt = s.statement;
    stmt.publisher = "other".into();
    let mut t = trust();
    t.trust(
        "other".into(),
        "test-key".into(),
        signing_key().verifying_key(),
    )
    .unwrap();
    let v = verify(&sign(stmt), &b, &t, Limits::default()).unwrap();
    assert_eq!(
        replace_publisher(&mut k, &mut a, "wrong-profile", &v, Some(rev)).unwrap_err(),
        Error::Conflict
    );
    assert_eq!(
        replace_publisher(&mut k, &mut a, "test-profile", &v, Some(rev)).unwrap(),
        InstallOutcome::Activated { revision: rev + 1 }
    );
    let after = state(&k);
    assert_eq!(after.active.as_ref().unwrap().publisher, "other");
    assert_eq!(after.active.as_ref().unwrap().manifest.version, "1.0.0");
    assert!(after.permissions.is_empty());
    assert!(matches!(
        request(&k, &id("sample-ext"), Permission::Network).unwrap(),
        Admission::Prompt(_)
    ));
}
#[test]
fn other_files_running_hold_only_what_they_declare_and_full_access_is_theirs_alone() {
    let (mut k, _dir, mut a) = installed(&[Permission::Network, Permission::Clipboard]);
    grant(&mut k, Permission::Network);
    let ext = id("sample-ext");
    assert_eq!(request(&k, &ext, Permission::Clipboard).unwrap(), Admission::Granted);
    // An earlier version restored in its place declares less: only that.
    let mut s = state(&k);
    let mut earlier = s.active.as_ref().unwrap().manifest.clone();
    earlier.permissions = BTreeSet::from([Permission::Network, Permission::FullAccess]);
    s.active.as_mut().unwrap().running = Some(Running {
        manifest: earlier,
        graph: "restored".into(),
    });
    s.revision += 1;
    k.compare_exchange(&ext, Some(s.revision - 1), &s).unwrap();
    assert_eq!(request(&k, &ext, Permission::Clipboard).unwrap(), Admission::Denied);
    assert_eq!(request(&k, &ext, Permission::Network).unwrap(), Admission::Granted);
    // Full access allowed for the release isn't allowed for other files.
    let mut s = state(&k);
    s.permissions.insert(
        Permission::FullAccess,
        PermissionDecision {
            publisher: s.active.as_ref().unwrap().publisher.clone(),
            decision: Decision::Allow,
            release: Some(s.active.as_ref().unwrap().release_id.clone()),
        },
    );
    assert!(!pm_store_host::permission::full_access(&s));
    pm_store_host::permission::grant(&mut s, &BTreeSet::from([Permission::FullAccess]));
    assert!(pm_store_host::permission::full_access(&s));
    // An update installs over what ran in its place.
    s.revision += 1;
    k.compare_exchange(&ext, Some(s.revision - 1), &s).unwrap();
    let rev = s.revision;
    install(&mut k, &mut a, "test-profile", &verified("2.0.0", &[Permission::Network]), Some(rev)).unwrap();
    let s = state(&k);
    assert!(s.active.as_ref().unwrap().running.is_none());
    assert!(!pm_store_host::permission::full_access(&s));
}
#[test]
fn reinstall_reuses_archived_data_and_decisions() {
    let (mut k, _dir, mut a) = installed(&[Permission::Assets]);
    grant(&mut k, Permission::Assets);
    let before = state(&k);
    uninstall(&mut k, &id("sample-ext"), 2).unwrap();
    install(
        &mut k,
        &mut a,
        "test-profile",
        &verified("2.0.0", &[Permission::Assets]),
        Some(3),
    )
    .unwrap();
    assert_eq!(state(&k).data_store, before.data_store);
    assert_eq!(state(&k).permissions, before.permissions);
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::Assets).unwrap(),
        Admission::Granted
    );
}
#[test]
fn failed_uninstall_is_atomic() {
    let (mut k, _dir, _a) = installed(&[]);
    k.fail_next_commit = true;
    assert!(uninstall(&mut k, &id("sample-ext"), 1).is_err());
    assert!(state(&k).active.is_some());
}
#[test]
fn kernel_double_checks_revision_and_identity() {
    let (mut k, _dir, _a) = installed(&[]);
    let mut s = state(&k);
    s.revision = 2;
    s.data_store = DataStoreIdentity::new("p", id("other-ext")).unwrap();
    assert!(k.compare_exchange(&id("sample-ext"), Some(1), &s).is_err());
    assert_eq!(state(&k).revision, 1);
}

#[test]
fn undeclared_permissions_cannot_be_prompted_or_granted() {
    let (k, _dir, _a) = installed(&[]);
    for p in [
        Permission::Network,
        Permission::Assets,
        Permission::Clipboard,
        Permission::ProjectWrite,
        Permission::FullAccess,
    ] {
        assert_eq!(
            request(&k, &id("sample-ext"), p).unwrap(),
            Admission::Denied
        );
    }
}
#[test]
fn full_access_routes_to_trusted_realm_without_bypassing_store_policy() {
    let (mut k, _dir, _a) = installed(&[Permission::FullAccess]);
    let Admission::Prompt(p) = request(&k, &id("sample-ext"), Permission::FullAccess).unwrap()
    else {
        panic!()
    };
    assert!(p.requires_trusted_realm);
    grant(&mut k, Permission::FullAccess);
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::FullAccess).unwrap(),
        Admission::RequiresTrustedRealm
    );
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::Network).unwrap(),
        Admission::Denied
    );
}
#[test]
fn method_policy_denies_unknown_methods_and_requires_every_capability() {
    let (mut k, _dir, _a) = installed(&[Permission::Network, Permission::Assets]);
    let mut p = MethodPolicy::default();
    p.register(
        "assets.importUrl".into(),
        BTreeSet::from([Permission::Assets, Permission::Network]),
    )
    .unwrap();
    assert!(
        p.authorize(&k, &id("sample-ext"), "assets.importUrl")
            .is_err()
    );
    grant(&mut k, Permission::Assets);
    p.authorize(&k, &id("sample-ext"), "assets.importUrl")
        .unwrap();
    let mut next = state(&k);
    next.revision += 1;
    next.permissions.get_mut(&Permission::Network).unwrap().decision = Decision::Deny;
    k.compare_exchange(&id("sample-ext"), Some(2), &next).unwrap();
    assert!(
        p.authorize(&k, &id("sample-ext"), "assets.importUrl")
            .is_err()
    );
    assert!(p.authorize(&k, &id("sample-ext"), "unknown").is_err());
    assert!(
        p.register("assets.importUrl".into(), BTreeSet::new())
            .is_err()
    );
    assert!(
        p.register(
            "everything".into(),
            BTreeSet::from([Permission::FullAccess])
        )
        .is_err()
    );
    uninstall(&mut k, &id("sample-ext"), 3).unwrap();
    assert!(
        p.authorize(&k, &id("sample-ext"), "assets.importUrl")
            .is_err()
    );
}
#[test]
fn added_permission_needs_new_consent_and_removed_permission_is_inactive() {
    let (mut k, _dir, mut a) = installed(&[Permission::Assets]);
    grant(&mut k, Permission::Assets);
    install(
        &mut k,
        &mut a,
        "test-profile",
        &verified("2.0.0", &[Permission::Network]),
        Some(2),
    )
    .unwrap();
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::Assets).unwrap(),
        Admission::Denied
    );
    assert!(matches!(
        request(&k, &id("sample-ext"), Permission::Network).unwrap(),
        Admission::Prompt(_)
    ));
    assert!(state(&k).permissions.contains_key(&Permission::Assets));
}

/// The person's approvals, recorded in one write as an install records them.
fn approve(k: &mut impl StoreKernel, approved: &BTreeSet<Permission>) {
    let mut next = state(k);
    let expected = next.revision;
    pm_store_host::permission::grant(&mut next, approved);
    next.revision += 1;
    k.compare_exchange(&id("sample-ext"), Some(expected), &next)
        .unwrap();
}

/// Approving what the release asks for allows it; a Deny already made
/// stands, and full access holds for exactly the release it was allowed for.
#[test]
fn approvals_allow_what_the_release_asks_but_keep_a_deny_and_bind_full_access() {
    let (mut k, _dir, _a) = installed(&[
        Permission::Network,
        Permission::Clipboard,
        Permission::FullAccess,
    ]);
    let mut next = state(&k);
    let publisher = next.active.as_ref().unwrap().publisher.clone();
    next.permissions.insert(
        Permission::Clipboard,
        PermissionDecision {
            publisher,
            decision: Decision::Deny,
            release: None,
        },
    );
    next.revision += 1;
    k.compare_exchange(&id("sample-ext"), Some(1), &next)
        .unwrap();
    let release = state(&k).active.unwrap().release_id;
    approve(
        &mut k,
        &[Permission::Network, Permission::Clipboard, Permission::FullAccess].into(),
    );
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::Network).unwrap(),
        Admission::Granted
    );
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::Clipboard).unwrap(),
        Admission::Denied
    );
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::FullAccess).unwrap(),
        Admission::RequiresTrustedRealm
    );
    assert!(full_access(&state(&k)));
    assert_eq!(
        state(&k).permissions[&Permission::FullAccess].release,
        Some(release.clone())
    );
    // Another release of the same publisher: full access asks again.
    let mut next = state(&k);
    next.active.as_mut().unwrap().release_id = "another-release".into();
    let active = next.active.clone().unwrap();
    assert_eq!(
        asks(Some(&next), &active.publisher, "another-release", &active.manifest),
        [Permission::FullAccess].into()
    );
    assert!(!full_access(&next));
    pm_store_host::permission::grant(&mut next, &BTreeSet::new());
    assert!(!next.permissions.contains_key(&Permission::FullAccess));
}

/// Only what was approved is granted: a permission the release declares
/// that the person wasn't asked about is never granted.
#[test]
fn approvals_grant_only_what_was_approved() {
    let (mut k, _dir, _a) = installed(&[Permission::Network, Permission::Clipboard]);
    let active = state(&k).active.unwrap();
    assert_eq!(
        asks(Some(&state(&k)), &active.publisher, &active.release_id, &active.manifest),
        [Permission::Network, Permission::Clipboard].into()
    );
    approve(&mut k, &[Permission::Network, Permission::Assets].into());
    assert_eq!(
        request(&k, &id("sample-ext"), Permission::Network).unwrap(),
        Admission::Granted
    );
    assert!(matches!(
        request(&k, &id("sample-ext"), Permission::Clipboard).unwrap(),
        Admission::Prompt(_)
    ));
    assert!(!state(&k).permissions.contains_key(&Permission::Assets));
    // Another publisher's decisions are no decision for this one.
    assert_eq!(
        asks(Some(&state(&k)), "someone-else", &active.release_id, &active.manifest),
        [Permission::Network, Permission::Clipboard].into()
    );
}

/// Durable trait double: exercises actual state/decision serialization across
/// process-like reopening, without claiming pm-kernel journal integration.
struct DiskKernel {
    root: std::path::PathBuf,
}
impl StoreKernel for DiskKernel {
    fn load(&self, id: &ExtensionId) -> Result<Option<ExtensionState>> {
        let path = self.root.join(format!("{}.json", id.as_str()));
        match fs::read(path) {
            Ok(b) => Ok(Some(serde_json::from_slice(&b).unwrap())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn compare_exchange(
        &mut self,
        id: &ExtensionId,
        expected: Option<u64>,
        next: &ExtensionState,
    ) -> Result<()> {
        if self.load(id)?.map(|s| s.revision) != expected {
            return Err(Error::Conflict);
        }
        let staged = self.root.join("next");
        fs::write(&staged, serde_json::to_vec(next).unwrap())?;
        fs::File::open(&staged)?.sync_all()?;
        fs::rename(staged, self.root.join(format!("{}.json", id.as_str())))?;
        fs::File::open(&self.root)?.sync_all()?;
        Ok(())
    }
}
#[test]
fn permission_and_archive_decisions_survive_durable_kernel_reopen() {
    let root = tempfile::tempdir().unwrap();
    let blobs = tempfile::tempdir().unwrap();
    let mut k = DiskKernel {
        root: root.path().into(),
    };
    let mut a = FileArtifacts::new(blobs.path()).unwrap();
    install(
        &mut k,
        &mut a,
        "profile",
        &verified("1.0.0", &[Permission::Assets]),
        None,
    )
    .unwrap();
    grant(&mut k, Permission::Assets);
    let identity = state(&k).data_store;
    drop(k);
    let mut reopened = DiskKernel {
        root: root.path().into(),
    };
    assert_eq!(
        request(&reopened, &id("sample-ext"), Permission::Assets).unwrap(),
        Admission::Granted
    );
    uninstall(&mut reopened, &id("sample-ext"), 2).unwrap();
    drop(reopened);
    let reopened = DiskKernel {
        root: root.path().into(),
    };
    let s = state(&reopened);
    assert!(s.active.is_none());
    assert_eq!(s.archives.len(), 1);
    assert_eq!(s.data_store, identity);
    assert!(!s.permissions.is_empty());
}

fn token(extension: &str, generation: u64) -> ViewToken {
    ViewToken {
        data_store: DataStoreIdentity::new("p", id(extension)).unwrap(),
        view: "panel".into(),
        generation,
    }
}
fn view() -> View {
    View::start(token("sample-ext", 100), 0, RecoveryPolicy::default())
        .unwrap()
        .0
}
fn fail_and_stop(v: &mut View, reason: Failure, now: u64) -> Action {
    let g = v.token().generation;
    assert!(matches!(
        v.fail(g, reason, now).unwrap(),
        Action::Seal { .. }
    ));
    assert!(matches!(v.sealed(g, now).unwrap(), Action::Stop { .. }));
    v.stopped(g, now).unwrap()
}
#[test]
fn view_ready_requests_authoritative_snapshot() {
    let mut v = view();
    assert!(matches!(
        v.ready(100, 1).unwrap(),
        Action::RestoreSnapshot { .. }
    ));
    assert!(v.ready(100, 2).is_err());
}
#[test]
fn view_crash_requires_seal_stop_exit_and_delay_before_recreation() {
    let mut v = view();
    v.ready(100, 1).unwrap();
    assert!(matches!(
        v.fail(100, pm_store_host::view::Failure::Crash, 10)
            .unwrap(),
        Action::Seal { .. }
    ));
    assert!(v.stopped(100, 10).is_err());
    assert!(v.restart(101, 10).is_err());
    v.sealed(100, 10).unwrap();
    assert!(matches!(
        v.stopped(100, 11).unwrap(),
        Action::ScheduleRestart {
            not_before_ms: 261,
            ..
        }
    ));
    assert_eq!(v.restart(101, 260).unwrap_err(), Error::Backpressure);
    let store = v.token().data_store.clone();
    assert!(matches!(
        v.restart(101, 261).unwrap(),
        Action::Create { .. }
    ));
    assert_eq!(v.token().data_store, store);
    assert!(v.ready(100, 262).is_err());
    v.ready(101, 262).unwrap();
}
#[test]
fn crash_loop_disables_after_bounded_restarts_and_can_be_explicitly_reenabled() {
    let mut v = view();
    let mut now = 1;
    for n in 0..3 {
        assert!(matches!(
            fail_and_stop(&mut v, pm_store_host::view::Failure::Crash, now),
            Action::ScheduleRestart { .. }
        ));
        now += 1000;
        v.restart(101 + n, now).unwrap();
        now += 1;
    }
    assert!(matches!(
        fail_and_stop(&mut v, pm_store_host::view::Failure::Crash, now),
        Action::Disabled { .. }
    ));
    v.restart(104, now + 1).unwrap();
}
#[test]
fn failure_window_expires_without_erasing_user_data() {
    let mut v = view();
    fail_and_stop(&mut v, pm_store_host::view::Failure::Crash, 1);
    v.restart(101, 1000).unwrap();
    v.ready(101, 1001).unwrap();
    let action = fail_and_stop(&mut v, pm_store_host::view::Failure::Crash, 61_000);
    assert!(matches!(
        action,
        Action::ScheduleRestart {
            not_before_ms: 61_250,
            ..
        }
    ));
}
#[test]
fn recovery_rejects_clock_reversal_and_stale_completion() {
    let mut v = view();
    v.ready(100, 5).unwrap();
    assert!(v.fail(100, pm_store_host::view::Failure::Crash, 4).is_err());
    v.fail(100, pm_store_host::view::Failure::Crash, 6).unwrap();
    assert!(v.sealed(99, 6).is_err());
    v.sealed(100, 6).unwrap();
    assert!(v.stopped(99, 7).is_err());
}
#[test]
fn zero_restart_budget_and_ready_deadline_are_explicit() {
    let (mut v, _) = View::start(
        token("sample-ext", 100),
        0,
        RecoveryPolicy {
            max_restarts: 0,
            ..RecoveryPolicy::default()
        },
    )
    .unwrap();
    assert!(v.ready(100, 20_000).is_err());
    assert!(matches!(
        fail_and_stop(&mut v, pm_store_host::view::Failure::ReadyTimeout, 20_000),
        Action::Disabled { .. }
    ));
}

/// A release the Store does not sign is admitted as the shipped app admits
/// one: by the registry's archive hash and git tree hash (the expected tree
/// is `git write-tree` of the same files), with an unsigned proof.
#[test]
fn a_registry_release_is_admitted_by_its_hashes_alone() {
    let manifest =
        br#"{"id":"synthetic-store","name":"Synthetic","version":"1.0.0","apiVersion":3,"permissions":[]}"#;
    let files = |extra: &[(&str, &[u8])]| {
        let mut entries: Vec<(String, Vec<u8>, u8)> = [
            ("manifest.json", &manifest[..]),
            ("index.ts", &b"export default function(){}"[..]),
            ("lib.ts", &b"export const a = 1;"[..]),
            ("lib/util.ts", &b"export const b = 2;"[..]),
        ]
        .iter()
        .chain(extra)
        .map(|(p, d)| (p.to_string(), d.to_vec(), b'0'))
        .collect();
        entries.reverse();
        pack(&entries)
    };
    let archive = files(&[]);
    let record = RegistryRelease {
        release_id: "synthetic-release".into(),
        extension: id("synthetic-store"),
        publisher: "synthetic-publisher".into(),
        tar_sha256: hash(&archive),
        tree_sha: "6281bb49d29ef4a2e6ddc428259b32bb824c665e".into(),
    };
    let admitted = admit_registry(&record, &archive, Limits::default()).unwrap();
    assert_eq!(admitted.statement().format, 0);
    assert_eq!(admitted.statement().publisher, "synthetic-publisher");
    assert_eq!(
        admitted.file("lib/util.ts"),
        Some(&b"export const b = 2;"[..])
    );
    assert_eq!(admitted.statement().files.len(), 4);
    // Another archive than the registry names.
    let other = files(&[("extra.ts", b"1")]);
    assert!(matches!(
        admit_registry(&record, &other, Limits::default()),
        Err(Error::Integrity("archive hash"))
    ));
    // The right archive hash, files the tree does not name.
    let forged = RegistryRelease {
        tar_sha256: hash(&other),
        ..record.clone()
    };
    assert!(matches!(
        admit_registry(&forged, &other, Limits::default()),
        Err(Error::Integrity("tree hash"))
    ));
    // A dot-entry is outside every tree: refused, never written unverified.
    let dotted = files(&[(".hidden", b"1")]);
    let dotted_record = RegistryRelease {
        tar_sha256: hash(&dotted),
        ..record.clone()
    };
    assert!(admit_registry(&dotted_record, &dotted, Limits::default()).is_err());
    // A manifest naming another extension than the registry recorded.
    let renamed = RegistryRelease {
        extension: id("another-store"),
        ..record
    };
    assert!(matches!(
        admit_registry(&renamed, &archive, Limits::default()),
        Err(Error::Integrity("manifest id"))
    ));
    // The same release from its git tree's files: no archive, same proof.
    let tree = |extra: &[(&str, &[u8])]| -> std::collections::BTreeMap<String, Vec<u8>> {
        [
            ("manifest.json", &manifest[..]),
            ("index.ts", &b"export default function(){}"[..]),
            ("lib.ts", &b"export const a = 1;"[..]),
            ("lib/util.ts", &b"export const b = 2;"[..]),
        ]
        .iter()
        .chain(extra)
        .map(|(p, d)| (p.to_string(), d.to_vec()))
        .collect()
    };
    let record = RegistryRelease {
        extension: id("synthetic-store"),
        ..renamed
    };
    let admitted = admit_tree(&record, tree(&[]), Limits::default()).unwrap();
    assert_eq!(admitted.statement().archive_sha256, record.tar_sha256);
    assert_eq!(admitted.statement().files.len(), 4);
    assert!(matches!(
        admit_tree(&record, tree(&[("extra.ts", b"1")]), Limits::default()),
        Err(Error::Integrity("tree hash"))
    ));
    assert!(admit_tree(&record, tree(&[(".hidden", b"1")]), Limits::default()).is_err());
    assert!(
        admit_tree(
            &record,
            tree(&[("node_modules/a.js", b"1")]),
            Limits::default()
        )
        .is_err()
    );
    // Audit 6: the name rule is history's, case included, so a release file
    // admitted here is never dropped at checkout.
    assert!(
        admit_tree(
            &record,
            tree(&[("Node_Modules/needed.ts", b"1")]),
            Limits::default()
        )
        .is_err()
    );
    // Audit 14: a folder spelled two ways would collapse into one.
    assert!(admit_tree(&record, tree(&[("Lib/x.ts", b"1")]), Limits::default()).is_err());
}

/// Audit 14: the signed path refuses two spellings of one file, which would
/// be written to the same place.
#[test]
fn a_signed_release_with_names_that_differ_only_in_case_is_refused() {
    let mut list = entries("1.0.0", &[]);
    list.push(("Index.js".into(), b"export default () => 1".to_vec(), b'0'));
    let (signed, bytes) = from_entries(&list);
    assert!(matches!(
        verify(&signed, &bytes, &trust(), Limits::default()),
        Err(Error::Integrity("duplicate or unsafe path"))
    ));
    let (signed, bytes) = from_entries(&entries("1.0.0", &[]));
    assert!(verify(&signed, &bytes, &trust(), Limits::default()).is_ok());
}

/// One version rule, the registry's: three numbers of up to six digits,
/// compared as numbers (a release published as `01.0.0` is 1.0.0).
#[test]
fn release_versions_follow_the_registry_rule_and_compare_as_numbers() {
    use pm_store_host::identity::{newer, release_version};
    assert_eq!(release_version("01.0.0"), Some([1, 0, 0]));
    assert_eq!(release_version("999999.0.1"), Some([999_999, 0, 1]));
    for bad in [
        "1.0",
        "1.0.0.0",
        "1.0.0-beta",
        "1000000.0.0",
        "v1.0.0",
        "1..0",
        "",
    ] {
        assert_eq!(release_version(bad), None, "{bad}");
    }
    assert!(newer("2.0.0", "01.0.0"));
    assert!(newer("1.10.0", "1.9.0"));
    assert!(!newer("1.0.0", "01.0.0"));
    assert!(!newer("bad", "1.0.0"));
}
