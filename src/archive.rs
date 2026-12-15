//! The package archive: a ustar tar stream, zstd-compressed.
//!
//! Member order is `+COMPACT_MANIFEST`, `+MANIFEST`, the files, then the directories
//! (psshd `docs/records/package-tool-147.md`, "Archive layout"). We write ustar headers
//! (the `tar` crate adds GNU long-name members for paths over 100 bytes; libarchive
//! reads those). Member names are relative (`usr/local/bin/hello`), as the record decides.

use std::io::Read;

use ruzstd::decoding::StreamingDecoder;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use tar::{Archive, Builder, EntryType, Header};

use crate::manifest::{Manifest, checksum};
use crate::{Error, Result, err};

/// What kind of payload member this is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberKind {
    File(Vec<u8>),
    /// A symlink and its target.
    Symlink(String),
    Dir,
}

/// One payload member (not a `+` metadata member).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Member name with no leading `/`.
    pub path: String,
    pub kind: MemberKind,
    pub mode: u32,
    pub uname: String,
    pub gname: String,
}

/// A package read back from bytes.
#[derive(Debug, Clone)]
pub struct Package {
    pub manifest: Manifest,
    pub compact: Manifest,
    pub members: Vec<Member>,
}

fn meta_header(size: u64) -> Result<Header> {
    let mut h = Header::new_ustar();
    h.set_entry_type(EntryType::Regular);
    h.set_mode(0o644);
    h.set_size(size);
    h.set_mtime(0);
    h.set_uid(0);
    h.set_gid(0);
    h.set_username("root")?;
    h.set_groupname("wheel")?;
    Ok(h)
}

/// Serialise a package: `manifest` becomes both metadata members, `members` follow in the
/// order given (the caller puts files before directories). Returns the compressed bytes.
pub fn write_package(manifest: &Manifest, members: &[Member]) -> Result<Vec<u8>> {
    let mut b = Builder::new(Vec::new());
    // pkg(8) 2.9 maps a RELATIVE member name to "//usr/..." (pkg_absolutepath with fromroot
    // starts with "/" and then adds another before each component) and then fails with "File
    // //usr/... not specified in the manifest"; absolute names, as pkg create writes, work.
    b.preserve_absolute(true);
    for (name, text) in [
        ("+COMPACT_MANIFEST", manifest.to_compact_json()),
        ("+MANIFEST", manifest.to_json()),
    ] {
        let mut h = meta_header(text.len() as u64)?;
        b.append_data(&mut h, name, text.as_bytes())?;
    }
    for m in members {
        let mut h = Header::new_ustar();
        h.set_mtime(0);
        h.set_uid(0);
        h.set_gid(0);
        h.set_username(&m.uname)?;
        h.set_groupname(&m.gname)?;
        h.set_mode(m.mode);
        match &m.kind {
            MemberKind::File(data) => {
                h.set_entry_type(EntryType::Regular);
                h.set_size(data.len() as u64);
                b.append_data(&mut h, format!("/{}", m.path), &data[..])?;
            }
            MemberKind::Symlink(target) => {
                h.set_entry_type(EntryType::Symlink);
                h.set_size(0);
                b.append_link(&mut h, format!("/{}", m.path), target)?;
            }
            MemberKind::Dir => {
                h.set_entry_type(EntryType::Directory);
                h.set_size(0);
                b.append_data(&mut h, format!("/{}", m.path), &[][..])?;
            }
        }
    }
    let tar_bytes = b.into_inner()?;
    Ok(compress_to_vec(&tar_bytes[..], CompressionLevel::Fastest))
}

/// Decompress and parse a package file. Fails unless the first two members are
/// `+COMPACT_MANIFEST` and `+MANIFEST`, and rejects any member that is not a regular file,
/// symlink or directory (pkg(8) rejects the same).
pub fn read_package(bytes: &[u8]) -> Result<Package> {
    let mut dec = StreamingDecoder::new(bytes).or_else(|e| err(format!("not a zstd file: {e}")))?;
    let mut tar_bytes = Vec::new();
    dec.read_to_end(&mut tar_bytes)
        .map_err(|e| Error(format!("zstd decode failed: {e}")))?;

    let mut ar = Archive::new(&tar_bytes[..]);
    let mut compact = None;
    let mut manifest = None;
    let mut members = Vec::new();
    for (idx, entry) in ar.entries()?.enumerate() {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        match idx {
            0 | 1 => {
                let want = if idx == 0 {
                    "+COMPACT_MANIFEST"
                } else {
                    "+MANIFEST"
                };
                if path != want {
                    return err(format!("member {idx} is {path:?}, expected {want}"));
                }
                let text =
                    String::from_utf8(data).or_else(|_| err(format!("{want} is not UTF-8")))?;
                let m = Manifest::from_json(&text)?;
                if idx == 0 {
                    compact = Some(m);
                } else {
                    manifest = Some(m);
                }
                continue;
            }
            _ => {}
        }
        let h = entry.header();
        let kind = match h.entry_type() {
            EntryType::Regular => MemberKind::File(data),
            EntryType::Symlink => {
                let t = entry
                    .link_name()?
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                MemberKind::Symlink(t)
            }
            EntryType::Directory => MemberKind::Dir,
            other => return err(format!("member {path:?} has unsupported type {other:?}")),
        };
        let h = entry.header();
        members.push(Member {
            path: path
                .trim_start_matches('/')
                .trim_end_matches('/')
                .to_owned(),
            kind,
            mode: h.mode()? & 0o7777,
            uname: h.username()?.unwrap_or("").to_owned(),
            gname: h.groupname()?.unwrap_or("").to_owned(),
        });
    }
    match (compact, manifest) {
        (Some(compact), Some(manifest)) => Ok(Package {
            manifest,
            compact,
            members,
        }),
        _ => err("package has no +COMPACT_MANIFEST and +MANIFEST"),
    }
}

impl Package {
    /// The member for an absolute manifest path, if any.
    pub fn member(&self, abs_path: &str) -> Option<&Member> {
        let rel = abs_path.trim_start_matches('/');
        self.members.iter().find(|m| m.path == rel)
    }

    /// Check every manifest file entry against its member: present, same kind, `1$` sum equal
    /// to the recomputed sha256 (any other sum type is refused, never skipped), and no
    /// regular-file member missing from the manifest.
    pub fn verify_checksums(&self) -> Result<()> {
        for (path, f) in &self.manifest.files {
            let Some(m) = self.member(path) else {
                return err(format!("{path}: listed in manifest but not in archive"));
            };
            let got = match (&m.kind, &f.symlink_target) {
                (MemberKind::File(data), None) => checksum(data),
                (MemberKind::Symlink(t), Some(want)) if t == want => checksum(t.as_bytes()),
                _ => return err(format!("{path}: member kind does not match manifest")),
            };
            if !f.sum.starts_with("1$") {
                return err(format!("{path}: unsupported checksum type in {:?}", f.sum));
            }
            if got != f.sum {
                return err(format!("{path}: checksum mismatch"));
            }
        }
        for m in &self.members {
            if matches!(m.kind, MemberKind::File(_))
                && !self.manifest.files.contains_key(&format!("/{}", m.path))
            {
                return err(format!("/{}: in archive but not in manifest", m.path));
            }
        }
        Ok(())
    }
}
