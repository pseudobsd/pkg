//! `remove`: delete an installed package.
//!
//! The package's database entry (`<database dir>/<name>/+MANIFEST`, see `db.rs`) names what it owns,
//! under the same root mapping as `install` (a manifest path `/usr/local/bin/x` is
//! `DIR/usr/local/bin/x`). Order:
//!
//! 1. Everything is checked first: the name is installed, and every file, directory and
//!    recorded path stays inside the root (plain components only, no symlinked parent that
//!    leads out of it). Any failure here touches nothing.
//! 2. Registered files are deleted. A file that is already gone is a warning, not an error.
//! 3. The database entry is deleted, then the database directory if it is now empty.
//! 4. Directories are removed deepest first, each only if it is empty (`rmdir`, so one that
//!    still holds anything is kept): the manifest's `directories`, plus the directories
//!    the install itself created (recorded in the entry's `+CREATED` file, which includes the
//!    parents of the files and the database directories). The root is never removed.
//!
//! Limit: a directory created by package A and later used by package B is recorded only for A;
//! it goes away when A is removed after B is, or stays if B is removed last (an empty directory
//! left behind, never a deletion of something in use).

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::db::Db;
use crate::install::{dest, valid_name};
use crate::manifest::Manifest;
use crate::{Error, Result, err};

/// What `remove` did, for the CLI to print.
#[derive(Debug)]
pub struct Removed {
    pub manifest: Manifest,
    /// Non-fatal problems (a registered file that was already missing, a non-file in its place).
    pub warnings: Vec<String>,
}

/// Refuse `p` if its parent resolves (through symlinks) to somewhere outside `real_root`.
fn check_inside(real_root: &Path, p: &Path, shown: &str) -> Result<()> {
    if let Some(parent) = p.parent() {
        match fs::canonicalize(parent) {
            Ok(rp) if !rp.starts_with(real_root) => {
                return err(format!("{shown}: resolves outside the root; refusing"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return err(format!("{}: {e}", parent.display())),
        }
    }
    Ok(())
}

/// Remove the installed package `name` from under `root`.
pub fn remove_package(name: &str, db: &Db) -> Result<Removed> {
    let root = db.root.as_path();
    if !valid_name(name) {
        return err(format!("unsafe package name {name:?}"));
    }
    let Some(m) = db.get(name)? else {
        return err(format!("{name}: not installed"));
    };
    let real_root =
        fs::canonicalize(root).map_err(|e| Error(format!("{}: {e}", root.display())))?;
    // ---- checks ----
    let mut files: Vec<(PathBuf, &String)> = Vec::new();
    for p in m.files.keys() {
        let d = dest(root, p)?;
        check_inside(&real_root, &d, p)?;
        files.push((d, p));
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for p in m.directories.keys() {
        let d = dest(root, p)?;
        check_inside(&real_root, &d, p)?;
        dirs.push(d);
    }
    for d in db.created(name) {
        check_inside(&real_root, &d, &d.display().to_string())?;
        dirs.push(d);
    }
    // ---- files ----
    let mut warnings = Vec::new();
    for (d, shown) in &files {
        match fs::symlink_metadata(d) {
            Ok(md) if md.is_dir() => warnings.push(format!("{shown}: is a directory; left alone")),
            Ok(_) => fs::remove_file(d).map_err(|e| Error(format!("{shown}: {e}")))?,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                warnings.push(format!("{shown}: already missing"));
            }
            Err(e) => return err(format!("{shown}: {e}")),
        }
    }
    // ---- database entry ----
    db.remove(name)?;
    // ---- directories, deepest first, only when empty; never the root ----
    dirs.retain(|d| d != root && d.starts_with(root));
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    dirs.dedup();
    for d in dirs {
        let _ = fs::remove_dir(&d);
    }
    Ok(Removed {
        manifest: m,
        warnings,
    })
}
