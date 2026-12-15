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
            "pseudobsd-pkg-rm-{}-{}",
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

/// Build a package `name` whose files are `files` (paths relative to the prefix) and whose
/// owned directories are `dirs`.
fn build(dir: &Path, name: &str, files: &[&str], dirs: &[&str]) -> PathBuf {
    let stage = dir.join(format!("stage-{name}"));
    for f in files {
        let p = stage.join(f);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, format!("{name} {f}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }
    for d in dirs {
        fs::create_dir_all(stage.join(d)).unwrap();
    }
    let dirs_json: Vec<String> = dirs.iter().map(|d| format!("{d:?}")).collect();
    let input = InputManifest::from_json(&format!(
        r#"{{"name":"{name}","version":"1.0","comment":"c","desc":"d",
        "prefix":"/usr/local","maintainer":"m@example.org","www":"https://example.org",
        "licenses":["MIT"],"licenselogic":"single","dirs":[{}]}}"#,
        dirs_json.join(",")
    ))
    .unwrap();
    let built = create_package(
        &input,
        &stage,
        &CreateOptions {
            abi: OWN_ABI.to_owned(),
        },
    )
    .unwrap();
    let f = dir.join(format!("{name}.pkg"));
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
fn install_then_remove_leaves_prefix_empty() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let f = build(
        &pk,
        "hello",
        &["bin/hello", "share/hello/doc/deep/readme.txt"],
        &["share/hello", "share/hello/doc"],
    );
    let root = t.0.join("root");
    fs::create_dir_all(&root).unwrap();
    let r = root.to_str().unwrap();
    let before = listing(&root);
    assert!(before.is_empty());

    let (ok, _, err) = cli(&["install", "--prefix", r, f.to_str().unwrap()]);
    assert!(ok, "{err}");
    let during = listing(&root);
    assert!(
        during
            .iter()
            .any(|e| e.starts_with("usr/local/share/hello/doc/deep/readme.txt")),
        "{during:?}"
    );

    let (ok, out, err) = cli(&["remove", "--prefix", r, "hello"]);
    assert!(ok, "{err}");
    assert_eq!(out, "hello 1.0 removed\n");
    assert_eq!(err, "");
    assert_eq!(listing(&root), before, "prefix not back to empty");
    let (ok, out, _) = cli(&["list", "--prefix", r]);
    assert!(ok);
    assert_eq!(out, "");
}

#[test]
fn remove_unknown_fails_and_changes_nothing() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let f = build(&pk, "hello", &["bin/hello"], &[]);
    let root = t.0.join("root");
    fs::create_dir_all(&root).unwrap();
    let r = root.to_str().unwrap();

    // Empty prefix.
    let (ok, _, err) = cli(&["remove", "--prefix", r, "nope"]);
    assert!(!ok);
    assert!(err.contains("nope: not installed"), "{err}");
    assert!(listing(&root).is_empty());

    // With another package installed.
    assert!(cli(&["install", "--prefix", r, f.to_str().unwrap()]).0);
    let before = listing(&root);
    for bad in ["nope", "../hello", ""] {
        let (ok, _, _) = cli(&["remove", "--prefix", r, bad]);
        assert!(!ok, "{bad:?}");
    }
    assert_eq!(listing(&root), before);
}

#[test]
fn other_packages_file_in_shared_dir_survives() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let a = build(
        &pk,
        "aaa",
        &["share/shared/a.txt", "bin/a"],
        &["share/shared"],
    );
    let b = build(&pk, "bbb", &["share/shared/b.txt"], &["share/shared"]);
    let root = t.0.join("root");
    fs::create_dir_all(&root).unwrap();
    let r = root.to_str().unwrap();
    assert!(cli(&["install", "--prefix", r, a.to_str().unwrap()]).0);
    assert!(cli(&["install", "--prefix", r, b.to_str().unwrap()]).0);

    let (ok, _, err) = cli(&["remove", "--prefix", r, "aaa"]);
    assert!(ok, "{err}");
    assert!(root.join("usr/local/share/shared/b.txt").exists());
    assert!(!root.join("usr/local/share/shared/a.txt").exists());
    assert!(!root.join("usr/local/bin").exists());
    assert!(db(&root).join("bbb/+MANIFEST").exists());
    assert!(!db(&root).join("aaa").exists());
    let (_, out, _) = cli(&["list", "--prefix", r]);
    assert_eq!(out, "bbb 1.0 MIT\n");

    // Removing the second leaves nothing it owns; only dirs that package a created and that
    // were non-empty at a's removal can remain, and they are empty now at most.
    let (ok, _, err) = cli(&["remove", "--prefix", r, "bbb"]);
    assert!(ok, "{err}");
    assert!(!root.join("usr/local/share/shared/b.txt").exists());
    assert!(!db(&root).exists());
}

#[test]
fn missing_file_is_a_warning_and_preexisting_dirs_stay() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let f = build(&pk, "hello", &["bin/hello", "bin/other"], &[]);
    let root = t.0.join("root");
    // usr/local/bin exists before the install and must survive the remove.
    fs::create_dir_all(root.join("usr/local/bin")).unwrap();
    let r = root.to_str().unwrap();
    let before = listing(&root);
    assert!(cli(&["install", "--prefix", r, f.to_str().unwrap()]).0);
    fs::remove_file(root.join("usr/local/bin/other")).unwrap();
    let (ok, out, err) = cli(&["remove", "--prefix", r, "hello"]);
    assert!(ok, "{err}");
    assert_eq!(out, "hello 1.0 removed\n");
    assert!(
        err.contains("/usr/local/bin/other: already missing"),
        "{err}"
    );
    assert_eq!(listing(&root), before);
}

#[test]
fn escaping_symlink_parent_is_refused_nothing_touched() {
    let t = Tmp::new();
    let pk = t.0.join("pk");
    fs::create_dir_all(&pk).unwrap();
    let f = build(&pk, "hello", &["share/x/file.txt"], &["share/x"]);
    let root = t.0.join("root");
    fs::create_dir_all(&root).unwrap();
    let r = root.to_str().unwrap();
    assert!(cli(&["install", "--prefix", r, f.to_str().unwrap()]).0);
    // Replace the owned dir by a symlink to a directory outside the root holding a same-named file.
    let outside = t.0.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("file.txt"), "keep\n").unwrap();
    let x = root.join("usr/local/share/x");
    fs::remove_dir_all(&x).unwrap();
    std::os::unix::fs::symlink(&outside, &x).unwrap();
    let before = listing(&root);
    let (ok, _, err) = cli(&["remove", "--prefix", r, "hello"]);
    assert!(!ok);
    assert!(err.contains("resolves outside the root"), "{err}");
    assert!(outside.join("file.txt").exists());
    assert_eq!(listing(&root), before);
}
