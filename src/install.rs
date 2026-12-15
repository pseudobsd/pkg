//! `install` (which is also upgrade, psshd #147 Decision 9) and `list`.
//!
//! Path mapping: the manifest's file paths are absolute under the package `prefix`
//! (`/usr/local/bin/hello`). `--prefix DIR` is the install ROOT: that file lands at
//! `DIR/usr/local/bin/hello`, and the database under `DIR` too (see `db.rs`).
//! With the default root `/` the layout is the real one; on the PS5 the package prefix is
//! `/data/pseudobsd`, so a package installs to `/data/pseudobsd/...` under root `/`.
//!
//! Order: everything is checked first (checksums, ABI, path safety, file conflicts with other
//! packages) and nothing is written until all checks pass. Then files are written under
//! temporary names (`<file>.pseudobsd-new`) and renamed into place; the database entry is staged
//! and swapped last; finally files of the old version that the new one lacks are removed.
//! A failure while staging removes every temporary file and every directory created, leaving
//! the root as it was. A failure during the rename pass (which only happens on a real I/O
//! error such as a directory where a file should go) removes the leftover temporaries but may
//! leave some files already renamed; the database still names the old version then.
//!
//! Same-version reinstall is allowed (it repairs a damaged install); so is a downgrade.
//! Whatever package file the user names replaces what is installed under that name.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use crate::archive::{MemberKind, Package, read_package};
use crate::db::{Db, mkdirs};
use crate::manifest::{Manifest, parse_perm};
use crate::{Result, err};

/// The ABI of this build of the installer, chosen by target: the PS5 target
/// (`target_vendor = "sie"`) gives PseudoBSD:1:amd64, so it refuses a FreeBSD-ABI package; every
/// other build is a FreeBSD 14 amd64 build. The cargo feature `ps5` forces the PS5 ABI on a host
/// build (`cargo build --features ps5`).
#[cfg(any(feature = "ps5", target_vendor = "sie"))]
pub const OWN_ABI: &str = crate::PS5_ABI;
#[cfg(not(any(feature = "ps5", target_vendor = "sie")))]
pub const OWN_ABI: &str = crate::DEFAULT_ABI;

const TMP_SUFFIX: &str = ".pseudobsd-new";

/// What `install` did, for the CLI to print.
#[derive(Debug)]
pub struct Installed {
    pub manifest: Manifest,
    /// The version that was replaced, if the package was already installed.
    pub replaced: Option<String>,
}

/// `root` joined with an absolute manifest path, refusing anything but plain components.
pub(crate) fn dest(root: &Path, abs: &str) -> Result<PathBuf> {
    if !abs.starts_with('/') {
        return err(format!("{abs}: manifest path is not absolute"));
    }
    let mut p = root.to_owned();
    for c in Path::new(abs).components() {
        match c {
            Component::RootDir => {}
            Component::Normal(n) => p.push(n),
            _ => return err(format!("{abs}: unsafe path")),
        }
    }
    Ok(p)
}

pub(crate) fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && !n.starts_with('.')
        && !n.ends_with(".new")
        && !n.ends_with(".old")
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

fn tmp_of(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(TMP_SUFFIX);
    PathBuf::from(s)
}

/// Install the package file bytes under `root`, for an installer whose own ABI is `own_abi`.
pub fn install_bytes(bytes: &[u8], db: &Db, own_abi: &str) -> Result<Installed> {
    let root = db.root.as_path();
    let pkg = read_package(bytes)?;
    // ---- checks: nothing is written until all pass ----
    pkg.verify_checksums()?;
    let m = &pkg.manifest;
    if m.abi.is_empty() {
        return err("package has no abi; refusing");
    }
    if m.abi != own_abi {
        return err(format!(
            "package abi {:?} does not match this installer's abi {:?}",
            m.abi, own_abi
        ));
    }
    if !valid_name(&m.name) {
        return err(format!("unsafe package name {:?}", m.name));
    }
    let old = db.get(&m.name)?;
    let carried = db.created(&m.name);
    for p in m.files.keys().chain(m.directories.keys()) {
        if db.contains(&dest(root, p)?) {
            return err(format!("{p}: inside the package database"));
        }
    }
    for other in db.all()? {
        if other.name == m.name {
            continue;
        }
        if let Some(p) = m.files.keys().find(|p| other.files.contains_key(*p)) {
            return err(format!("{p}: already installed by package {}", other.name));
        }
    }
    // ---- stage ----
    let mut created: Vec<PathBuf> = Vec::new();
    let mut temps: Vec<(PathBuf, PathBuf)> = Vec::new();
    let staged = stage(&pkg, root, db, &mut created, &carried, &mut temps);
    if let Err(e) = staged {
        rollback(db, &m.name, &temps, &created);
        return Err(e);
    }
    // ---- commit ----
    for (i, (tmp, fin)) in temps.iter().enumerate() {
        if let Err(e) = fs::rename(tmp, fin) {
            rollback(db, &m.name, &temps[i..], &created);
            return err(format!("{}: {e}", fin.display()));
        }
    }
    if let Err(e) = db.swap(&m.name) {
        db.unstage(&m.name);
        return Err(e);
    }
    // ---- drop files of the old version that the new one lacks ----
    if let Some(o) = &old {
        let keep: BTreeSet<&String> = m.files.keys().collect();
        for p in o.files.keys().filter(|p| !keep.contains(p)) {
            let d = dest(root, p)?;
            if fs::symlink_metadata(&d).is_ok() {
                let _ = fs::remove_file(&d);
            }
        }
        let keepd: BTreeSet<&String> = m.directories.keys().collect();
        let mut gone: Vec<&String> = o
            .directories
            .keys()
            .filter(|p| !keepd.contains(p))
            .collect();
        gone.sort_by_key(|p| std::cmp::Reverse(p.len()));
        for p in gone {
            let _ = fs::remove_dir(dest(root, p)?);
        }
    }
    Ok(Installed {
        manifest: m.clone(),
        replaced: old.map(|o| o.version),
    })
}

fn stage(
    pkg: &Package,
    root: &Path,
    db: &Db,
    created: &mut Vec<PathBuf>,
    carried: &[PathBuf],
    temps: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<()> {
    let m = &pkg.manifest;
    for (p, d) in &m.directories {
        let path = dest(root, p)?;
        if !path.exists() {
            mkdirs(&path, created)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(parse_perm(&d.perm)?))?;
        }
    }
    for (p, f) in &m.files {
        let fin = dest(root, p)?;
        if let Some(parent) = fin.parent() {
            mkdirs(parent, created)?;
        }
        let tmp = tmp_of(&fin);
        let Some(member) = pkg.member(p) else {
            return err(format!("{p}: not in archive"));
        };
        match &member.kind {
            MemberKind::File(data) => {
                let mut oo = fs::OpenOptions::new();
                oo.write(true).create_new(true);
                let mut fh = oo
                    .open(&tmp)
                    .map_err(|e| crate::Error(format!("{}: {e}", tmp.display())))?;
                temps.push((tmp.clone(), fin));
                std::io::Write::write_all(&mut fh, data)?;
                drop(fh);
                fs::set_permissions(&tmp, fs::Permissions::from_mode(parse_perm(&f.perm)?))?;
            }
            MemberKind::Symlink(target) => {
                symlink(target, &tmp)
                    .map_err(|e| crate::Error(format!("{}: {e}", tmp.display())))?;
                temps.push((tmp, fin));
            }
            MemberKind::Dir => return err(format!("{p}: directory member listed as file")),
        }
    }
    db.stage(m, created, carried)
}

/// Remove temporaries, the staged db entry, and directories we created (if still empty).
fn rollback(db: &Db, name: &str, temps: &[(PathBuf, PathBuf)], created: &[PathBuf]) {
    for (tmp, _) in temps {
        let _ = fs::remove_file(tmp);
    }
    db.unstage(name);
    for d in created.iter().rev() {
        let _ = fs::remove_dir(d);
    }
}

/// Read a package file and install it.
pub fn install_file(file: &Path, db: &Db, own_abi: &str) -> Result<Installed> {
    let bytes = fs::read(file).map_err(|e| crate::Error(format!("{}: {e}", file.display())))?;
    install_bytes(&bytes, db, own_abi)
}

/// One line per installed package: `name version license(s)`, sorted by name. Licenses are
/// joined with ` | ` for `or`, ` & ` for `and`, and a plain comma for a single license list.
pub fn list_lines(db: &Db) -> Result<Vec<String>> {
    Ok(db
        .all()?
        .iter()
        .map(|m| format!("{} {} {}", m.name, m.version, licenses(m)))
        .collect())
}

fn licenses(m: &Manifest) -> String {
    let sep = match m.licenselogic.as_str() {
        "or" => " | ",
        "and" => " & ",
        _ => ", ",
    };
    m.licenses.join(sep)
}

/// `info` with no name: one `name-version  comment` line per installed package, sorted by name.
pub fn info_all(db: &Db) -> Result<Vec<String>> {
    Ok(db
        .all()?
        .iter()
        .map(|m| format!("{}-{}  {}", m.name, m.version, m.comment))
        .collect())
}

/// `info NAME`: the installed package's manifest fields, one `Key: value` line each, then the
/// description. An unknown name is an error.
pub fn info_lines(db: &Db, name: &str) -> Result<Vec<String>> {
    if !valid_name(name) {
        return err(format!("unsafe package name {name:?}"));
    }
    let Some(m) = db.get(name)? else {
        return err(format!("{name}: not installed"));
    };
    let mut out: Vec<String> = [
        ("Name", m.name.as_str()),
        ("Version", &m.version),
        ("Origin", &m.origin),
        ("Comment", &m.comment),
        ("Maintainer", &m.maintainer),
        ("WWW", &m.www),
        ("Licenses", &licenses(&m)),
        ("ABI", &m.abi),
        ("Prefix", &m.prefix),
        ("Flat size", &format!("{} bytes", m.flatsize)),
    ]
    .iter()
    .map(|(k, v)| format!("{k}: {v}"))
    .collect();
    out.push("Description:".to_owned());
    out.extend(m.desc.lines().map(str::to_owned));
    Ok(out)
}
