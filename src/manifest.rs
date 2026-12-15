//! The package manifest: the pkg(8) key subset we read and write, as compact JSON.
//!
//! Spec: psshd `docs/records/package-tool-147.md` ("Manifest keys", "File checksums").

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{Result, err};

/// One entry of the `files` map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// `1$<64 lower-case hex sha256>` (of the content, or of the target string of a symlink).
    pub sum: String,
    pub uname: String,
    pub gname: String,
    /// Four-digit octal string with a leading 0, e.g. `0755`.
    pub perm: String,
    pub symlink_target: Option<String>,
}

/// One entry of the `directories` map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub uname: String,
    pub gname: String,
    pub perm: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub origin: String,
    pub name: String,
    pub comment: String,
    pub version: String,
    pub desc: String,
    pub maintainer: String,
    pub www: String,
    pub prefix: String,
    pub abi: String,
    pub licenses: Vec<String>,
    /// `single`, `or` or `and`.
    pub licenselogic: String,
    pub flatsize: u64,
    /// Absolute path -> entry.
    pub files: BTreeMap<String, FileEntry>,
    /// Absolute path -> entry (only directories the package owns).
    pub directories: BTreeMap<String, DirEntry>,
}

/// `1$<sha256 hex>` of `data`.
pub fn checksum(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut s = String::with_capacity(2 + 64);
    s.push_str("1$");
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Permission string as pkg writes it: `%#4.4o`.
pub fn perm_string(mode: u32) -> String {
    let s = format!("{:04o}", mode & 0o7777);
    if s.starts_with('0') {
        s
    } else {
        format!("0{s}")
    }
}

/// Parse a permission string (octal digits) into a mode.
pub fn parse_perm(s: &str) -> Result<u32> {
    u32::from_str_radix(s, 8).or_else(|_| err(format!("bad perm string {s:?}")))
}

/// Legacy `arch` form of an ABI string: `FreeBSD:14:amd64` -> `freebsd:14:x86:64`.
pub fn legacy_arch(abi: &str) -> String {
    let parts: Vec<&str> = abi.splitn(3, ':').collect();
    if parts.len() != 3 {
        return abi.to_ascii_lowercase();
    }
    let arch = match parts[2] {
        "amd64" => "x86:64",
        "i386" => "x86:32",
        "aarch64" => "aarch64:64",
        other => other,
    };
    format!("{}:{}:{}", parts[0].to_ascii_lowercase(), parts[1], arch)
}

/// Percent-encode a string the way we write `desc` and path keys: `%`, non-ASCII,
/// control characters and space become `%XX`.
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b == b'%' || !(0x21..=0x7e).contains(&b) {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

/// Inverse of [`url_encode`]. A `%` not followed by two hex digits is kept literally.
pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Manifest {
    /// Compact JSON of the full manifest (`+MANIFEST`).
    pub fn to_json(&self) -> String {
        self.to_value(true).to_string()
    }

    /// Compact JSON without `files` and `directories` (`+COMPACT_MANIFEST`).
    pub fn to_compact_json(&self) -> String {
        self.to_value(false).to_string()
    }

    fn to_value(&self, full: bool) -> Value {
        let mut m = Map::new();
        m.insert("origin".into(), json!(self.origin));
        m.insert("name".into(), json!(self.name));
        m.insert("comment".into(), json!(self.comment));
        m.insert("version".into(), json!(self.version));
        m.insert("desc".into(), json!(url_encode(&self.desc)));
        m.insert("maintainer".into(), json!(self.maintainer));
        m.insert("www".into(), json!(self.www));
        m.insert("prefix".into(), json!(self.prefix));
        m.insert("abi".into(), json!(self.abi));
        m.insert("arch".into(), json!(legacy_arch(&self.abi)));
        m.insert("licenses".into(), json!(self.licenses));
        m.insert("licenselogic".into(), json!(self.licenselogic));
        m.insert("flatsize".into(), json!(self.flatsize));
        if full {
            if !self.files.is_empty() {
                let mut files = Map::new();
                for (path, f) in &self.files {
                    let mut e = Map::new();
                    e.insert("sum".into(), json!(f.sum));
                    e.insert("uname".into(), json!(f.uname));
                    e.insert("gname".into(), json!(f.gname));
                    e.insert("perm".into(), json!(f.perm));
                    if let Some(t) = &f.symlink_target {
                        e.insert("symlink_target".into(), json!(t));
                    }
                    files.insert(url_encode(path), Value::Object(e));
                }
                m.insert("files".into(), Value::Object(files));
            }
            if !self.directories.is_empty() {
                let mut dirs = Map::new();
                for (path, d) in &self.directories {
                    dirs.insert(
                        url_encode(path),
                        json!({"uname": d.uname, "gname": d.gname, "perm": d.perm}),
                    );
                }
                m.insert("directories".into(), Value::Object(dirs));
            }
        }
        Value::Object(m)
    }

    /// Parse manifest JSON. Requires the eight pkg keys plus `abi`; unknown keys are ignored
    /// (as pkg does); a known key of the wrong type is an error.
    pub fn from_json(text: &str) -> Result<Manifest> {
        let v: Value =
            serde_json::from_str(text).or_else(|e| err(format!("manifest is not JSON: {e}")))?;
        let Value::Object(o) = v else {
            return err("manifest is not a JSON object");
        };
        let licenses = match o.get("licenses") {
            None => Vec::new(),
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect(),
            Some(_) => return err("manifest key licenses is not an array"),
        };
        let mut files = BTreeMap::new();
        if let Some(fv) = o.get("files") {
            let Value::Object(fm) = fv else {
                return err("manifest key files is not an object");
            };
            for (k, e) in fm {
                files.insert(
                    url_decode(k),
                    FileEntry {
                        sum: req_str(e, "sum")?,
                        uname: opt_str(e, "uname").unwrap_or_else(|| "root".into()),
                        gname: opt_str(e, "gname").unwrap_or_else(|| "wheel".into()),
                        perm: req_str(e, "perm")?,
                        symlink_target: opt_str(e, "symlink_target"),
                    },
                );
            }
        }
        let mut directories = BTreeMap::new();
        if let Some(dv) = o.get("directories") {
            let Value::Object(dm) = dv else {
                return err("manifest key directories is not an object");
            };
            for (k, e) in dm {
                directories.insert(
                    url_decode(k),
                    DirEntry {
                        uname: opt_str(e, "uname").unwrap_or_else(|| "root".into()),
                        gname: opt_str(e, "gname").unwrap_or_else(|| "wheel".into()),
                        perm: req_str(e, "perm")?,
                    },
                );
            }
        }
        let top = Value::Object(o.clone());
        Ok(Manifest {
            origin: req_str(&top, "origin")?,
            name: req_str(&top, "name")?,
            comment: req_str(&top, "comment")?,
            version: req_str(&top, "version")?,
            desc: url_decode(&req_str(&top, "desc")?),
            maintainer: req_str(&top, "maintainer")?,
            www: req_str(&top, "www")?,
            prefix: req_str(&top, "prefix")?,
            abi: req_str(&top, "abi")?,
            licenses,
            licenselogic: opt_str(&top, "licenselogic").unwrap_or_else(|| "single".into()),
            flatsize: o.get("flatsize").and_then(Value::as_u64).unwrap_or(0),
            files,
            directories,
        })
    }
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn req_str(v: &Value, key: &str) -> Result<String> {
    match v.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => err(format!("manifest key {key} is not a string")),
        None => err(format!("manifest is missing required key {key}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_roundtrip() {
        for s in ["plain", "a b", "100% sure", "caf\u{e9}", "/usr/local/x y"] {
            assert_eq!(url_decode(&url_encode(s)), s);
        }
        assert_eq!(url_encode("a b%"), "a%20b%25");
    }

    #[test]
    fn checksum_known_value() {
        assert_eq!(
            checksum(b""),
            "1$e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn perm_and_arch() {
        assert_eq!(perm_string(0o755), "0755");
        assert_eq!(perm_string(0o4755), "04755");
        assert_eq!(perm_string(0o100644), "0644");
        assert_eq!(legacy_arch("FreeBSD:14:amd64"), "freebsd:14:x86:64");
        assert_eq!(legacy_arch("PseudoBSD:1:amd64"), "pseudobsd:1:x86:64");
    }

    #[test]
    fn missing_key_is_rejected() {
        assert!(Manifest::from_json(r#"{"name":"x"}"#).is_err());
        assert!(Manifest::from_json("[]").is_err());
    }
}
