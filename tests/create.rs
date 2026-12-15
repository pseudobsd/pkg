use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use pseudobsd_pkg::archive::{MemberKind, read_package};
use pseudobsd_pkg::create::{CreateOptions, InputManifest, create_package};
use pseudobsd_pkg::manifest::Manifest;
use pseudobsd_pkg::{DEFAULT_ABI, PS5_ABI};
use sha2::{Digest, Sha256};

static N: AtomicU32 = AtomicU32::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!(
            "pseudobsd-pkg-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const INPUT: &str = r#"{
  "name": "hello", "version": "1.0", "comment": "Says hello",
  "desc": "A one-line shell script.\nCaf\u00e9 100% done.",
  "maintainer": "alice@example.org", "www": "https://example.org/hello",
  "licenses": ["MIT", "Apache-2.0"], "dirs": ["share/hello"]
}"#;

fn stage(root: &Path) {
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::create_dir_all(root.join("share/hello")).unwrap();
    fs::create_dir_all(root.join("share/empty-unowned")).unwrap();
    fs::write(root.join("bin/hello"), "#!/bin/sh\necho hello\n").unwrap();
    fs::set_permissions(root.join("bin/hello"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.join("share/hello/README"), "readme with a space.txt\n").unwrap();
    fs::write(root.join("share/hello/a b.txt"), "spaced name\n").unwrap();
    symlink("hello", root.join("bin/hi")).unwrap();
}

fn hex_sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn create_and_read_back() {
    let t = Tmp::new();
    stage(&t.0);
    let input = InputManifest::from_json(INPUT).unwrap();
    let built = create_package(&input, &t.0, &CreateOptions::default()).unwrap();
    assert_eq!(built.file_name, "hello-1.0.pkg");
    assert_eq!(&built.bytes[..4], &[0x28, 0xb5, 0x2f, 0xfd], "zstd magic");

    let pkg = read_package(&built.bytes).unwrap();
    let m = &pkg.manifest;
    assert_eq!(pkg.compact.name, "hello");
    assert!(pkg.compact.files.is_empty());
    assert_eq!(m, &built.manifest);

    // The eight required keys plus abi, as raw JSON.
    let raw: serde_json::Value = serde_json::from_str(&m.to_json()).unwrap();
    for k in [
        "origin",
        "name",
        "comment",
        "version",
        "desc",
        "maintainer",
        "www",
        "prefix",
        "abi",
    ] {
        assert!(raw[k].is_string(), "missing string key {k}");
    }
    assert_eq!(m.abi, DEFAULT_ABI);
    assert_eq!(m.prefix, "/usr/local");
    assert_eq!(m.origin, "local/hello");
    assert_eq!(m.desc, "A one-line shell script.\nCaf\u{e9} 100% done.");
    assert_eq!(m.licenses, ["MIT", "Apache-2.0"]);
    assert_eq!(m.licenselogic, "or");
    assert_eq!(raw["arch"], "freebsd:14:x86:64");

    // File list.
    let names: Vec<&str> = m.files.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "/usr/local/bin/hello",
            "/usr/local/bin/hi",
            "/usr/local/share/hello/README",
            "/usr/local/share/hello/a b.txt",
        ]
    );
    assert_eq!(
        m.directories.keys().collect::<Vec<_>>(),
        ["/usr/local/share/hello"]
    );

    // Checksums equal an independent sha256 of the staged content.
    for (path, f) in &m.files {
        let rel = path.strip_prefix("/usr/local/").unwrap();
        let want = if let Some(t) = &f.symlink_target {
            hex_sha256(t.as_bytes())
        } else {
            hex_sha256(&fs::read(t.0.join(rel)).unwrap())
        };
        assert_eq!(f.sum, format!("1${want}"), "{path}");
    }
    assert_eq!(m.files["/usr/local/bin/hello"].perm, "0755");
    assert_eq!(
        m.files["/usr/local/bin/hi"].symlink_target.as_deref(),
        Some("hello")
    );
    assert_eq!(m.files["/usr/local/bin/hello"].uname, "root");
    assert_eq!(m.files["/usr/local/bin/hello"].gname, "wheel");

    // flatsize: file sizes plus the symlink's target length.
    let sizes = 21 + 24 + 12 + "hello".len();
    assert_eq!(m.flatsize, sizes as u64);

    // Archive content: payload round-trips, files before directories, relative names.
    pkg.verify_checksums().unwrap();
    let hello = pkg.member("/usr/local/bin/hello").unwrap();
    assert_eq!(
        hello.kind,
        MemberKind::File(b"#!/bin/sh\necho hello\n".to_vec())
    );
    assert_eq!(hello.mode, 0o755);
    assert_eq!(hello.path, "usr/local/bin/hello");
    assert_eq!(
        pkg.member("/usr/local/bin/hi").unwrap().kind,
        MemberKind::Symlink("hello".into())
    );
    let last = pkg.members.last().unwrap();
    assert_eq!(
        (last.path.as_str(), &last.kind),
        ("usr/local/share/hello", &MemberKind::Dir)
    );
    assert_eq!(
        pkg.members.len(),
        5,
        "4 files + 1 owned dir; unowned dirs are not packaged"
    );

    // Re-reading the manifest JSON gives the same manifest.
    assert_eq!(&Manifest::from_json(&m.to_json()).unwrap(), m);
}

#[test]
fn ps5_flag_sets_ps5_abi_and_prefix() {
    let t = Tmp::new();
    stage(&t.0);
    let input = InputManifest::from_json(INPUT).unwrap();
    let built = create_package(&input, &t.0, &CreateOptions::ps5()).unwrap();
    let pkg = read_package(&built.bytes).unwrap();
    assert_eq!(pkg.manifest.abi, "PseudoBSD:1:amd64");
    assert_eq!(pkg.manifest.abi, PS5_ABI);
    assert_eq!(pkg.manifest.prefix, "/data/pseudobsd");
    assert!(pkg.manifest.files.contains_key("/data/pseudobsd/bin/hello"));
    assert!(
        pkg.manifest
            .to_json()
            .contains("\"arch\":\"pseudobsd:1:x86:64\"")
    );
    pkg.verify_checksums().unwrap();
}

#[test]
fn create_is_reproducible() {
    let t = Tmp::new();
    stage(&t.0);
    let input = InputManifest::from_json(INPUT).unwrap();
    let a = create_package(&input, &t.0, &CreateOptions::default()).unwrap();
    let b = create_package(&input, &t.0, &CreateOptions::default()).unwrap();
    assert_eq!(a.bytes, b.bytes);
}

#[test]
fn tampered_content_fails_verification() {
    let t = Tmp::new();
    stage(&t.0);
    let input = InputManifest::from_json(INPUT).unwrap();
    let built = create_package(&input, &t.0, &CreateOptions::default()).unwrap();
    let mut pkg = read_package(&built.bytes).unwrap();
    for m in &mut pkg.members {
        if m.path.ends_with("bin/hello") {
            m.kind = MemberKind::File(b"evil".to_vec());
        }
    }
    let e = pkg.verify_checksums().unwrap_err();
    assert!(e.to_string().contains("checksum mismatch"), "{e}");
    assert!(read_package(b"not a package").is_err());
}

#[test]
fn bad_inputs_are_rejected() {
    let t = Tmp::new();
    stage(&t.0);
    let no_license = INPUT.replace(r#""licenses": ["MIT", "Apache-2.0"],"#, "");
    assert!(InputManifest::from_json(&no_license).is_err());
    assert!(InputManifest::from_json(&INPUT.replace("\"name\": \"hello\",", "")).is_err());
    assert!(InputManifest::from_json(&INPUT.replace("\"dirs\"", "\"bogus\"")).is_err());

    let input = InputManifest::from_json(INPUT).unwrap();
    symlink("/etc/passwd", t.0.join("bin/abs")).unwrap();
    let e = create_package(&input, &t.0, &CreateOptions::default()).unwrap_err();
    assert!(e.to_string().contains("absolute symlink"), "{e}");
    fs::remove_file(t.0.join("bin/abs")).unwrap();

    let mut missing_dir = input.clone();
    missing_dir.dirs.push("share/nope".into());
    assert!(create_package(&missing_dir, &t.0, &CreateOptions::default()).is_err());
}

#[test]
fn cli_create_and_remove_usage() {
    let t = Tmp::new();
    let root = t.0.join("stage");
    fs::create_dir_all(&root).unwrap();
    stage(&root);
    fs::write(t.0.join("hello.json"), INPUT).unwrap();
    let bin = env!("CARGO_BIN_EXE_pseudobsd-pkg");
    let out = t.0.join("out");
    let run = |extra: &[&str]| {
        Command::new(bin)
            .args(["create", "--manifest"])
            .arg(t.0.join("hello.json"))
            .arg("--root")
            .arg(&root)
            .arg("--output")
            .arg(&out)
            .args(extra)
            .output()
            .unwrap()
    };
    let r = run(&[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let pkg = read_package(&fs::read(out.join("hello-1.0.pkg")).unwrap()).unwrap();
    assert_eq!(pkg.manifest.abi, DEFAULT_ABI);

    let r = run(&["--ps5"]);
    assert!(r.status.success());
    let pkg = read_package(&fs::read(out.join("hello-1.0.pkg")).unwrap()).unwrap();
    assert_eq!(pkg.manifest.abi, PS5_ABI);

    assert!(
        !run(&["--ps5", "--abi", "FreeBSD:15:amd64"])
            .status
            .success()
    );

    let r = Command::new(bin).arg("remove").output().unwrap();
    assert_eq!(r.status.code(), Some(1), "remove without a name");
    assert!(String::from_utf8_lossy(&r.stderr).contains("needs a package"));
}

/// pkg(8) 2.9 turns a relative member name into "//usr/..." and then fails with "File
/// //usr/... not specified in the manifest" (found live on the FreeBSD test host, psshd #147.9), so
/// payload members must carry absolute names as `pkg create` writes them.
#[test]
fn payload_member_names_are_absolute() {
    use std::io::Read;
    let t = Tmp::new();
    stage(&t.0);
    let input = InputManifest::from_json(INPUT).unwrap();
    let built = create_package(&input, &t.0, &CreateOptions::default()).unwrap();
    let mut tar_bytes = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(&built.bytes[..])
        .unwrap()
        .read_to_end(&mut tar_bytes)
        .unwrap();
    let mut ar = tar::Archive::new(&tar_bytes[..]);
    let names: Vec<String> = ar
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(&names[..2], ["+COMPACT_MANIFEST", "+MANIFEST"]);
    for n in &names[2..] {
        assert!(n.starts_with("/usr/local/"), "member name {n:?}");
        assert!(!n.starts_with("//"), "member name {n:?}");
    }
    assert!(names.iter().any(|n| n == "/usr/local/bin/hello"));
}
