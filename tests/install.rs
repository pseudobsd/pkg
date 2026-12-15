use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use pseudobsd_pkg::create::{CreateOptions, InputManifest, create_package};
use pseudobsd_pkg::db::DEFAULT_DB_DIR;
use pseudobsd_pkg::install::OWN_ABI;

static N: AtomicU32 = AtomicU32::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!(
            "pseudobsd-pkg-inst-{}-{}",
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

fn input(version: &str) -> InputManifest {
    InputManifest::from_json(&format!(
        r#"{{"name":"hello","version":"{version}","comment":"c","desc":"d",
        "prefix":"/usr/local","maintainer":"m@example.org","www":"https://example.org",
        "licenses":["MIT","Apache-2.0"],"licenselogic":"or","dirs":["share/hello"]}}"#
    ))
    .unwrap()
}

/// Build a hello package file: 1.0 has bin/hello and share/hello/old.txt; 1.1 has bin/hello
/// and share/hello/new.txt instead.
fn build(dir: &Path, version: &str, abi: &str) -> PathBuf {
    let stage = dir.join(format!("stage-{version}-{}", abi.replace(':', "_")));
    fs::create_dir_all(stage.join("bin")).unwrap();
    fs::create_dir_all(stage.join("share/hello")).unwrap();
    let script = stage.join("bin/hello");
    fs::write(&script, format!("#!/bin/sh\necho hello {version}\n")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let extra = if version == "1.0" {
        "old.txt"
    } else {
        "new.txt"
    };
    fs::write(stage.join("share/hello").join(extra), "x\n").unwrap();
    let built = create_package(
        &input(version),
        &stage,
        &CreateOptions {
            abi: abi.to_owned(),
        },
    )
    .unwrap();
    let f = dir.join(format!("{version}-{}.pkg", abi.replace(':', "_")));
    fs::write(&f, &built.bytes).unwrap();
    f
}

/// The default database of this build under `root` (the PS5 build has its own).
fn db(root: &Path) -> PathBuf {
    root.join(DEFAULT_DB_DIR.trim_start_matches('/'))
}

fn cli(args: &[&str]) -> (bool, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_pseudobsd-pkg"))
        .args(args)
        .output()
        .unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// Full recursive listing: path, kind and mode (symlinks with target), sorted.
fn listing(root: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let md = fs::symlink_metadata(&p).unwrap();
            let rel = p.strip_prefix(base).unwrap().display().to_string();
            if md.file_type().is_symlink() {
                out.push(format!("{rel} -> {}", fs::read_link(&p).unwrap().display()));
            } else if md.is_dir() {
                out.push(format!("{rel}/ {:o}", md.permissions().mode() & 0o7777));
                walk(base, &p, out);
            } else {
                out.push(format!("{rel} {:o}", md.permissions().mode() & 0o7777));
            }
        }
    }
    let mut v = Vec::new();
    walk(root, root, &mut v);
    v.sort();
    v
}

#[test]
fn install_run_list_upgrade() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let v10 = build(&pk, "1.0", OWN_ABI);
    let v11 = build(&pk, "1.1", OWN_ABI);
    let root = t.0.join("root");
    let r = root.to_str().unwrap();

    let (ok, out, err) = cli(&["install", "--prefix", r, v10.to_str().unwrap()]);
    assert!(ok, "install 1.0 failed: {err}");
    assert_eq!(out, "hello 1.0 installed\n");

    let hello = root.join("usr/local/bin/hello");
    assert_eq!(
        fs::metadata(&hello).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let o = Command::new(&hello).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "hello 1.0\n");
    assert!(root.join("usr/local/share/hello/old.txt").exists());
    assert!(db(&root).join("hello/+MANIFEST").exists());

    let (ok, out, _) = cli(&["list", "--prefix", r]);
    assert!(ok);
    assert_eq!(out, "hello 1.0 MIT | Apache-2.0\n");

    // Upgrade: 1.1 over 1.0, 1.0's old.txt must be gone, no temporaries left.
    let (ok, out, err) = cli(&["install", "--prefix", r, v11.to_str().unwrap()]);
    assert!(ok, "install 1.1 failed: {err}");
    assert_eq!(out, "hello 1.1 installed (replaced 1.0)\n");
    let o = Command::new(&hello).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "hello 1.1\n");
    assert!(!root.join("usr/local/share/hello/old.txt").exists());
    assert!(root.join("usr/local/share/hello/new.txt").exists());
    let l = listing(&root);
    assert!(
        l.iter()
            .all(|e| !e.contains(".pseudobsd-new") && !e.contains(".new") && !e.contains(".old")),
        "{l:?}"
    );
    let (_, out, _) = cli(&["list", "--prefix", r]);
    assert_eq!(out, "hello 1.1 MIT | Apache-2.0\n");

    // Same-version reinstall is allowed.
    let (ok, out, _) = cli(&["install", "--prefix", r, v11.to_str().unwrap()]);
    assert!(ok);
    assert_eq!(out, "hello 1.1 installed (replaced 1.1)\n");
}

#[test]
fn corrupted_package_refused_nothing_written() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let good = build(&pk, "1.0", OWN_ABI);
    // Corrupt one content byte of the script by rebuilding the tar with changed data:
    // decode, flip, re-encode via the library, keeping the manifest sum.
    let mut pkg = pseudobsd_pkg::archive::read_package(&fs::read(&good).unwrap()).unwrap();
    for m in &mut pkg.members {
        if m.path == "usr/local/bin/hello"
            && let pseudobsd_pkg::archive::MemberKind::File(d) = &mut m.kind
        {
            d[3] ^= 0x01;
        }
    }
    let bad = pk.join("bad.pkg");
    fs::write(
        &bad,
        pseudobsd_pkg::archive::write_package(&pkg.manifest, &pkg.members).unwrap(),
    )
    .unwrap();

    let root = t.0.join("root");
    fs::create_dir_all(&root).unwrap();
    let before = listing(&root);
    let (ok, _, err) = cli(&[
        "install",
        "--prefix",
        root.to_str().unwrap(),
        bad.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(err.contains("checksum mismatch"), "{err}");
    assert_eq!(listing(&root), before);
    assert!(before.is_empty());
}

#[test]
fn wrong_abi_refused_nothing_written() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let other = if OWN_ABI == pseudobsd_pkg::PS5_ABI {
        pseudobsd_pkg::DEFAULT_ABI
    } else {
        pseudobsd_pkg::PS5_ABI
    };
    let wrong = build(&pk, "1.0", other);
    let root = t.0.join("root");
    fs::create_dir_all(&root).unwrap();
    let before = listing(&root);
    let (ok, _, err) = cli(&[
        "install",
        "--prefix",
        root.to_str().unwrap(),
        wrong.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(err.contains("does not match this installer's abi"), "{err}");
    assert_eq!(listing(&root), before);
    assert!(before.is_empty());
    // Case difference is also refused (byte-for-byte).
    let lower = build(&pk, "1.1", &OWN_ABI.to_ascii_lowercase());
    let (ok, _, _) = cli(&[
        "install",
        "--prefix",
        root.to_str().unwrap(),
        lower.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(listing(&root).is_empty());
}

#[test]
fn info_and_db_dir() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let file = build(&pk, "1.0", OWN_ABI);
    let root = t.0.join("root");
    fs::create_dir_all(&root).unwrap();
    let r = root.to_str().unwrap();
    let at = ["--prefix", r, "--db-dir", "/opt/db"];
    let run = |cmd: &str, extra: &[&str]| cli(&[&[cmd][..], &at[..], extra].concat());

    let (ok, _, err) = run("install", &[file.to_str().unwrap()]);
    assert!(ok, "{err}");
    assert!(root.join("opt/db/hello/+MANIFEST").exists());
    assert!(!db(&root).exists());

    let (ok, out, err) = run("info", &[]);
    assert!(ok, "{err}");
    assert_eq!(out, "hello-1.0  c\n");

    let (ok, out, err) = run("info", &["hello"]);
    assert!(ok, "{err}");
    assert!(
        out.starts_with("Name: hello\nVersion: 1.0\n"),
        "unexpected info: {out}"
    );
    assert!(out.contains("\nLicenses: MIT | Apache-2.0\n"), "{out}");

    let (ok, out, err) = run("info", &["absent"]);
    assert!(!ok);
    assert_eq!(out, "");
    assert_eq!(err, "pkg info: absent: not installed\n");

    // The default database does not see it, and a bad --db-dir is refused before any write.
    let (ok, out, _) = cli(&["info", "--prefix", r]);
    assert!(ok);
    assert_eq!(out, "");
    let before = listing(&root);
    for bad in ["opt/db", "/opt/../../db", "/"] {
        let (ok, _, _) = cli(&[
            "install",
            "--prefix",
            r,
            "--db-dir",
            bad,
            file.to_str().unwrap(),
        ]);
        assert!(!ok, "--db-dir {bad} accepted");
    }
    assert_eq!(listing(&root), before);

    // A package may not write into the database it is being recorded in.
    let (ok, _, err) = cli(&[
        "install",
        "--prefix",
        r,
        "--db-dir",
        "/usr/local/share",
        file.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(err.contains("inside the package database"), "{err}");

    let (ok, _, err) = run("remove", &["hello"]);
    assert!(ok, "{err}");
    assert!(listing(&root).is_empty(), "{:?}", listing(&root));
}
