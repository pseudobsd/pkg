//! `create`: build a package file from a staging directory and a per-package input manifest.
//! The input format is documented in `docs/input-manifest.md`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::archive::{Member, MemberKind, write_package};
use crate::manifest::{DirEntry, FileEntry, Manifest, checksum, perm_string};
use crate::{DEFAULT_ABI, Result, err};

/// Default prefix of a FreeBSD package.
pub const FREEBSD_PREFIX: &str = "/usr/local";
/// Default prefix of a PS5 (PseudoBSD) package.
pub const PSEUDOBSD_PREFIX: &str = "/data/pseudobsd";

/// The per-package input (parsed `docs/input-manifest.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputManifest {
    pub name: String,
    pub version: String,
    pub comment: String,
    pub desc: String,
    pub maintainer: String,
    pub origin: Option<String>,
    pub www: Option<String>,
    pub prefix: Option<String>,
    pub licenses: Vec<String>,
    pub licenselogic: Option<String>,
    /// Owned directories, relative to the prefix.
    pub dirs: Vec<String>,
}

/// Options of one `create` run.
#[derive(Debug, Clone)]
pub struct CreateOptions {
    pub abi: String,
}

impl Default for CreateOptions {
    fn default() -> Self {
        CreateOptions {
            abi: DEFAULT_ABI.to_owned(),
        }
    }
}

impl CreateOptions {
    /// Options for a PS5 (PseudoBSD) package.
    pub fn ps5() -> Self {
        CreateOptions {
            abi: crate::PS5_ABI.to_owned(),
        }
    }
}

fn str_field(
    o: &serde_json::Map<String, Value>,
    key: &str,
    required: bool,
) -> Result<Option<String>> {
    match o.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(_) => err(format!(
            "input manifest key {key} must be a non-empty string"
        )),
        None if required => err(format!("input manifest is missing required key {key}")),
        None => Ok(None),
    }
}

fn str_list(o: &serde_json::Map<String, Value>, key: &str) -> Result<Vec<String>> {
    match o.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::String(s) => Ok(s.clone()),
                _ => err(format!(
                    "input manifest key {key} must be an array of strings"
                )),
            })
            .collect(),
        Some(_) => err(format!(
            "input manifest key {key} must be an array of strings"
        )),
    }
}

impl InputManifest {
    pub fn from_json(text: &str) -> Result<InputManifest> {
        let v: Value = serde_json::from_str(text)
            .or_else(|e| err(format!("input manifest is not JSON: {e}")))?;
        let Value::Object(o) = v else {
            return err("input manifest is not a JSON object");
        };
        const KNOWN: [&str; 11] = [
            "name",
            "version",
            "comment",
            "desc",
            "maintainer",
            "origin",
            "www",
            "prefix",
            "licenses",
            "licenselogic",
            "dirs",
        ];
        if let Some(k) = o.keys().find(|k| !KNOWN.contains(&k.as_str())) {
            return err(format!("input manifest has unknown key {k}"));
        }
        let im = InputManifest {
            name: str_field(&o, "name", true)?.unwrap(),
            version: str_field(&o, "version", true)?.unwrap(),
            comment: str_field(&o, "comment", true)?.unwrap(),
            desc: str_field(&o, "desc", true)?.unwrap(),
            maintainer: str_field(&o, "maintainer", true)?.unwrap(),
            origin: str_field(&o, "origin", false)?,
            www: str_field(&o, "www", false)?,
            prefix: str_field(&o, "prefix", false)?,
            licenses: str_list(&o, "licenses")?,
            licenselogic: str_field(&o, "licenselogic", false)?,
            dirs: str_list(&o, "dirs")?,
        };
        if im.licenses.is_empty() {
            return err("input manifest needs at least one entry in licenses");
        }
        if let Some(l) = &im.licenselogic
            && !["single", "or", "and"].contains(&l.as_str())
        {
            return err(format!("licenselogic must be single, or or and, not {l:?}"));
        }
        if im.name.contains(['/', ' ']) || im.version.contains(['/', ' ']) {
            return err("name and version must not contain '/' or spaces");
        }
        Ok(im)
    }
}

/// A finished package: its file name (`<name>-<version>.pkg`), bytes and manifest.
#[derive(Debug, Clone)]
pub struct Built {
    pub file_name: String,
    pub bytes: Vec<u8>,
    pub manifest: Manifest,
}

fn walk(dir: &Path, rel: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
    let mut names: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    names.sort_by_key(|e| e.file_name());
    for e in names {
        let abs = e.path();
        let r = rel.join(e.file_name());
        let ft = e.file_type()?;
        if ft.is_dir() {
            out.push((abs.clone(), r.clone()));
            walk(&abs, &r, out)?;
        } else {
            out.push((abs, r));
        }
    }
    Ok(())
}

fn rel_str(p: &Path) -> Result<String> {
    match p.to_str() {
        Some(s) => Ok(s.to_owned()),
        None => err(format!("path {p:?} is not UTF-8")),
    }
}

/// Build a package from `root` (a staging directory whose contents map onto the prefix:
/// `root/bin/hello` becomes `<prefix>/bin/hello`) and the input manifest.
pub fn create_package(input: &InputManifest, root: &Path, opts: &CreateOptions) -> Result<Built> {
    let ps5 = opts.abi.to_ascii_lowercase().starts_with("pseudobsd:");
    let prefix = input.prefix.clone().unwrap_or_else(|| {
        if ps5 {
            PSEUDOBSD_PREFIX
        } else {
            FREEBSD_PREFIX
        }
        .to_owned()
    });
    if !prefix.starts_with('/') || prefix.len() < 2 {
        return err(format!(
            "prefix {prefix:?} must be an absolute path other than /"
        ));
    }
    let prefix = prefix.trim_end_matches('/').to_owned();
    if !fs::metadata(root)?.is_dir() {
        return err(format!("{} is not a directory", root.display()));
    }

    let owned: BTreeSet<String> = input
        .dirs
        .iter()
        .map(|d| d.trim_matches('/').to_owned())
        .collect();
    let mut seen_dirs = BTreeSet::new();

    let mut tree = Vec::new();
    walk(root, Path::new(""), &mut tree)?;

    let mut files = BTreeMap::new();
    let mut dirs = BTreeMap::new();
    let mut file_members = Vec::new();
    let mut dir_members = Vec::new();
    let mut flatsize = 0u64;
    let mut inodes = HashSet::new();

    for (abs, rel) in tree {
        let rel_s = rel_str(&rel)?;
        let md = fs::symlink_metadata(&abs)?;
        let full = format!("{prefix}/{rel_s}");
        let member_path = full.trim_start_matches('/').to_owned();
        let ft = md.file_type();
        if ft.is_dir() {
            if owned.contains(&rel_s) {
                seen_dirs.insert(rel_s);
                let perm = perm_string(md.mode());
                dirs.insert(
                    full,
                    DirEntry {
                        uname: "root".into(),
                        gname: "wheel".into(),
                        perm,
                    },
                );
                dir_members.push(Member {
                    path: member_path,
                    kind: MemberKind::Dir,
                    mode: md.mode() & 0o7777,
                    uname: "root".into(),
                    gname: "wheel".into(),
                });
            }
            continue;
        }
        let (kind, sum, target) = if ft.is_file() {
            let data = fs::read(&abs)?;
            let sum = checksum(&data);
            (MemberKind::File(data), sum, None)
        } else if ft.is_symlink() {
            let t = rel_str(&fs::read_link(&abs)?)?;
            if t.starts_with('/') {
                return err(format!(
                    "{}: absolute symlink target {t:?}; use a relative target",
                    abs.display()
                ));
            }
            let sum = checksum(t.as_bytes());
            (MemberKind::Symlink(t.clone()), sum, Some(t))
        } else {
            return err(format!(
                "{} is not a regular file, symlink or directory",
                abs.display()
            ));
        };
        if inodes.insert((md.dev(), md.ino())) || ft.is_symlink() {
            flatsize += md.len();
        }
        files.insert(
            full,
            FileEntry {
                sum,
                uname: "root".into(),
                gname: "wheel".into(),
                perm: perm_string(md.mode()),
                symlink_target: target,
            },
        );
        file_members.push(Member {
            path: member_path,
            kind,
            mode: md.mode() & 0o7777,
            uname: "root".into(),
            gname: "wheel".into(),
        });
    }
    if let Some(missing) = owned.difference(&seen_dirs).next() {
        return err(format!(
            "dirs entry {missing:?} is not a directory in {}",
            root.display()
        ));
    }
    if files.is_empty() {
        return err(format!("{} contains no files", root.display()));
    }

    let licenselogic = input.licenselogic.clone().unwrap_or_else(|| {
        if input.licenses.len() > 1 {
            "or"
        } else {
            "single"
        }
        .to_owned()
    });
    let manifest = Manifest {
        origin: input
            .origin
            .clone()
            .unwrap_or_else(|| format!("local/{}", input.name)),
        name: input.name.clone(),
        comment: input.comment.clone(),
        version: input.version.clone(),
        desc: input.desc.clone(),
        maintainer: input.maintainer.clone(),
        www: input.www.clone().unwrap_or_else(|| "UNKNOWN".to_owned()),
        prefix,
        abi: opts.abi.clone(),
        licenses: input.licenses.clone(),
        licenselogic,
        flatsize,
        files,
        directories: dirs,
    };
    file_members.extend(dir_members);
    let bytes = write_package(&manifest, &file_members)?;
    Ok(Built {
        file_name: format!("{}-{}.pkg", manifest.name, manifest.version),
        bytes,
        manifest,
    })
}
