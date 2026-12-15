//! The local package database: plain files under the install root, no sqlite.
//!
//! Layout: `<database dir>/<name>/+MANIFEST` holds the full manifest (the same JSON
//! that was in the package) of each installed package. The set of directories under
//! the database dir is the set of installed packages; the files a package owns are the
//! keys of its manifest's `files` map.
//!
//! The database dir is [`DEFAULT_DB_DIR`], or the one given with `--db-dir`. Either way it is
//! written like a manifest path (absolute) and mapped under the install root.

use std::fs;
use std::path::{Path, PathBuf};

use crate::install::dest;
use crate::manifest::Manifest;
use crate::{Error, Result, err};

/// Default database directory of the PS5 build: under PseudoBSD's prefix, because the console's
/// `/` is read-only.
#[cfg(any(feature = "ps5", target_vendor = "sie"))]
pub const DEFAULT_DB_DIR: &str = "/data/pseudobsd/var/db/pkg";
/// Default database directory of every other build. Not `/var/db/pkg`: that is FreeBSD pkg's own.
#[cfg(not(any(feature = "ps5", target_vendor = "sie")))]
pub const DEFAULT_DB_DIR: &str = "/var/db/pseudobsd-pkg";
/// Name of the manifest file inside a package's database entry.
pub const MANIFEST_FILE: &str = "+MANIFEST";
/// Name of the file in a package's database entry listing the directories its install created
/// (one path per line, relative to the install root), so `remove` can take them away again.
pub const CREATED_FILE: &str = "+CREATED";

pub struct Db {
    /// The install root (`--prefix`).
    pub root: PathBuf,
    /// The database directory, already joined to the root.
    dir: PathBuf,
}

impl Db {
    /// The database under `root`, in `db_dir` (an absolute path, mapped under the root like a
    /// manifest path) or in [`DEFAULT_DB_DIR`].
    pub fn new(root: &Path, db_dir: Option<&str>) -> Result<Db> {
        let given = db_dir.unwrap_or(DEFAULT_DB_DIR);
        let dir = dest(root, given)?;
        if dir == root {
            return err(format!("{given}: the database dir cannot be the root"));
        }
        Ok(Db {
            root: root.to_owned(),
            dir,
        })
    }

    /// Whether `path` (already joined to the root) is the database directory or inside it.
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.dir)
    }

    pub fn entry_dir(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The manifest of an installed package, if installed.
    pub fn get(&self, name: &str) -> Result<Option<Manifest>> {
        let p = self.entry_dir(name).join(MANIFEST_FILE);
        match fs::read_to_string(&p) {
            Ok(t) => Ok(Some(Manifest::from_json(&t)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => err(format!("{}: {e}", p.display())),
        }
    }

    /// Every installed package, sorted by name. Entries ending in `.new` or `.old` are
    /// leftovers of an interrupted install and are skipped.
    pub fn all(&self) -> Result<Vec<Manifest>> {
        let rd = match fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::from(e)),
        };
        let mut names = Vec::new();
        for e in rd {
            let n = e?.file_name().to_string_lossy().into_owned();
            if !n.ends_with(".new") && !n.ends_with(".old") {
                names.push(n);
            }
        }
        names.sort();
        let mut out = Vec::new();
        for n in names {
            if let Some(m) = self.get(&n)? {
                out.push(m);
            }
        }
        Ok(out)
    }

    /// Write the entry for `m` under a temporary name (`<name>.new`), ready for [`Db::swap`].
    /// Creates the database directory if needed and returns the directories it created.
    /// `created` (plus `carried`, the directories an earlier install of the same package
    /// created) is recorded in the entry's `+CREATED` file.
    pub fn stage(
        &self,
        m: &Manifest,
        created: &mut Vec<PathBuf>,
        carried: &[PathBuf],
    ) -> Result<()> {
        mkdirs(&self.dir, created)?;
        let tmp = self.dir.join(format!("{}.new", m.name));
        if tmp.exists() {
            fs::remove_dir_all(&tmp)?;
        }
        fs::create_dir(&tmp)?;
        fs::write(tmp.join(MANIFEST_FILE), m.to_json())?;
        let mut lines: Vec<String> = Vec::new();
        for d in carried.iter().chain(created.iter()) {
            if let Ok(rel) = d.strip_prefix(&self.root) {
                let l = rel.to_string_lossy().into_owned();
                if !l.is_empty() && !l.contains('\n') && !lines.contains(&l) {
                    lines.push(l);
                }
            }
        }
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        fs::write(tmp.join(CREATED_FILE), text)?;
        Ok(())
    }

    /// The directories (joined to the root) recorded in the entry's `+CREATED` file; empty if
    /// there is none. Lines that are not plain relative paths are dropped.
    pub fn created(&self, name: &str) -> Vec<PathBuf> {
        let Ok(t) = fs::read_to_string(self.entry_dir(name).join(CREATED_FILE)) else {
            return Vec::new();
        };
        t.lines()
            .filter(|l| {
                !l.is_empty()
                    && Path::new(l)
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
            })
            .map(|l| self.root.join(l))
            .collect()
    }

    /// Delete an installed package's entry, then the database directory if it is now empty.
    pub fn remove(&self, name: &str) -> Result<()> {
        fs::remove_dir_all(self.entry_dir(name))
            .map_err(|e| Error(format!("{}: {e}", self.entry_dir(name).display())))?;
        let _ = fs::remove_dir(&self.dir);
        Ok(())
    }

    /// Discard a staged entry.
    pub fn unstage(&self, name: &str) {
        let _ = fs::remove_dir_all(self.dir.join(format!("{name}.new")));
    }

    /// Make the staged entry the live one (the old one, if any, is removed).
    pub fn swap(&self, name: &str) -> Result<()> {
        let live = self.entry_dir(name);
        let new = self.dir.join(format!("{name}.new"));
        let old = self.dir.join(format!("{name}.old"));
        if live.exists() {
            let _ = fs::remove_dir_all(&old);
            fs::rename(&live, &old)?;
        }
        fs::rename(&new, &live)?;
        let _ = fs::remove_dir_all(&old);
        Ok(())
    }
}

/// `create_dir_all` that records each directory it actually creates (outermost first).
pub fn mkdirs(dir: &Path, created: &mut Vec<PathBuf>) -> Result<()> {
    let mut missing = Vec::new();
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d.as_os_str().is_empty() || d.exists() {
            break;
        }
        missing.push(d.to_owned());
        cur = d.parent();
    }
    for d in missing.into_iter().rev() {
        fs::create_dir(&d).map_err(|e| Error(format!("{}: {e}", d.display())))?;
        created.push(d);
    }
    Ok(())
}
