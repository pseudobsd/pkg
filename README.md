# pkg (pseudobsd-pkg)

`pkg`, the package tool for PseudoBSD. The program is named for its implementation,
`pseudobsd-pkg`; on the console `pkg` is its command name, an alias file the package installs
(psshd `docs/adding-commands.md` "Command names and implementations"). It builds (and, in later versions, installs, lists and removes)
packages in the FreeBSD pkg(8) file format: a ustar tar archive, zstd-compressed, whose first two
members are `+COMPACT_MANIFEST` and `+MANIFEST` (compact JSON), followed by the files and then
the directories. The format subset we read and write is specified in the psshd record
`docs/records/package-tool-147.md`; this crate is written from that description, not from
pkg(8) source.

License: MIT OR Apache-2.0 (see `LICENSE-MIT`, `LICENSE-APACHE`).

## Status

| Command | State |
|---------|-------|
| `create` | implemented |
| `install` (also upgrade), `info`, `list` | implemented |
| `remove` | implemented |

## Usage

```
pseudobsd-pkg create --manifest hello.json --root stage/ [--output out/] [--ps5 | --abi ABI]
```

- `--root` is a staging directory; its contents map onto the package prefix
  (`stage/bin/hello` becomes `<prefix>/bin/hello`).
- `--manifest` is the per-package input file, documented in `docs/input-manifest.md`.
- ABI: the default is `FreeBSD:14:amd64`, because the FreeBSD test host runs
  14.x (14.5 in the psshd docs) and FreeBSD's pkg accepts an ABI that is a prefix of, or glob
  matching, its own. `--ps5` sets `PseudoBSD:1:amd64` (psshd #147 Decision 6) and the default
  prefix `/data/pseudobsd` instead of `/usr/local`. `--abi` sets any other string.
- The output is `<name>-<version>.pkg`. It is reproducible: no timestamps, fixed ownership
  (`root`/`wheel`, uid/gid 0), sorted members.

```
pkg install [--prefix DIR] [--db-dir DIR] <package file>
pkg info [--prefix DIR] [--db-dir DIR] [<name>]
pkg list [--prefix DIR] [--db-dir DIR]
```

- **Root mapping.** `--prefix DIR` (default `/`) is the install ROOT, not the package prefix:
  the manifest's absolute paths land under it, so `/usr/local/bin/hello` is installed at
  `DIR/usr/local/bin/hello` (a PS5 package, prefix `/data/pseudobsd`, lands at
  `DIR/data/pseudobsd/...`; with root `/` that is the real path). Modes and symlinks are kept;
  ownership is not changed (non-root installs work).
- **Database**: plain files, `<database dir>/<name>/+MANIFEST` (the full manifest JSON of
  the installed version). The database dir defaults to `/data/pseudobsd/var/db/pkg` in the PS5
  build (the console's `/` is read-only) and `/var/db/pseudobsd-pkg` in every other build (not
  `/var/db/pkg`, which is FreeBSD pkg's own). `--db-dir DIR` names another: an absolute path,
  mapped under the install root like a package path (`..`, a relative path and `/` are refused).
  A package installed with `--db-dir` is only seen by later commands given the same one.
  A package with a path inside the database dir is refused. A database written under the tool's
  earlier name is not read, and packages built for its earlier ABI are refused.
  The directory names are the installed set; the manifest's `files`
  and `directories` keys are what the package owns. `list` prints `name version licenses`
  (licenses joined by ` | ` for `or`, ` & ` for `and`, `, ` for `single`).
- **`info`**: with no name, one `name-version  comment` line per installed package; with a name,
  its manifest fields (`Name:`, `Version:`, ... `Flat size:`, `Description:`). An unknown name
  is an error (exit 1).
- **Install order**: read, verify every `1$` sha256 (any other sum type, a missing or extra
  member is refused), require `abi` to equal the installer's own ABI byte for byte (a missing
  `abi` is refused; no prefix, glob, case folding or override flag), refuse a file already
  owned by another installed package. Nothing is written until all of that passes. Then files
  are written as `<file>.pseudobsd-new` and renamed into place, the database entry is swapped, and
  files and owned directories of the old version that the new one lacks are removed. A failure
  while staging removes every temporary file and created directory.
- **Upgrade is install** (Decision 9): installing over an installed name replaces it. A
  same-version reinstall and a downgrade are allowed too (the package file you name wins).
- **Installer ABI**: a compile-time constant chosen by target. The default build is
  `FreeBSD:14:amd64`; the PS5 build (`make PS5_PAYLOAD_SDK=...`, `target_vendor = "sie"`, on
  psshd's package kit) is `PseudoBSD:1:amd64` (psshd #152.3); `--features ps5` forces it on a
  host build. There is no
  `--abi` flag on `install`.

```
pkg remove [--prefix DIR] [--db-dir DIR] <name>
```

- Deletes exactly the files the installed package's database entry registers
  (`<database dir>/<name>/+MANIFEST`), under the same root mapping as `install`.
  A registered file that is already missing is a warning on stderr, not an error. A path that
  is not plain-absolute, or whose parent resolves (through a symlink) outside the root, is
  refused before anything is touched. An unknown name is an error (exit 1), nothing touched.
- Then the database entry, then the database directory if empty, then directories, deepest
  first, each only if it is empty (never the root, never one that still has content): the
  manifest's `directories` and the directories `install` created, which it records in the
  entry's `+CREATED` file (one root-relative path per line; an upgrade carries the list over).
  So installing into an empty prefix and removing leaves the prefix empty.
- Limit: a directory is recorded only for the package whose install created it. If A created
  `share/shared` and B later used it, removing A leaves it (B's files are in it) and removing B
  afterwards does not take it either: an empty directory is left behind, never a deletion of
  something in use. A directory that already existed before the install is never removed
  unless the manifest lists it in `directories`.

PS5 package: `make PS5_PAYLOAD_SDK=... PS5=1 PSEUDOBSD_PKG=<host pseudobsd-pkg> all package` writes
`build/pkg-ps5/pseudobsd-pkg-<version>.pkg` (psshd `tools/package-kit/README.md`).

Build and test: `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`.
`rust-toolchain.toml` pins the stable Rust that was current when the pin was last bumped.
If a Homebrew `cargo` comes first on PATH it ignores that pin and fails with "requires rustc
1.100"; put rustup's first: `PATH="$(dirname "$(rustup which cargo)"):$PATH" cargo build`.

## Dependencies

No C dependency: no `-sys` crate and no `cc` build script (`cargo tree --target all` lists
none). Latest stable versions were looked up on crates.io on 2026-12-07 PST
(`cargo search`); none is held back.

Direct:

| Crate | Version | License | Use |
|-------|---------|---------|-----|
| `ruzstd` | 0.9.1 | MIT | zstd encode (level `Fastest`) and decode, pure Rust |
| `tar` | 0.4.46 | MIT OR Apache-2.0 | tar read/write (`default-features = false`: no `xattr`, so no `rustix`) |
| `sha2` | 0.11.3 | MIT OR Apache-2.0 | sha256 file checksums |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | manifest and input-manifest JSON |

Transitive (from `cargo metadata`, `--target all` tree):

| Crate | Version | License | Pulled in by |
|-------|---------|---------|--------------|
| `twox-hash` | 2.1.5 | MIT | `ruzstd` |
| `filetime` | 0.2.30 | MIT/Apache-2.0 | `tar` |
| `libc` | 0.2.191 | MIT OR Apache-2.0 | `tar`, `filetime`, `cpufeatures` (Rust declarations only, not a `-sys` crate) |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | `sha2`, `filetime` |
| `cpufeatures` | 0.3.1 | MIT OR Apache-2.0 | `sha2` |
| `digest` | 0.11.3 | MIT OR Apache-2.0 | `sha2` |
| `block-buffer` | 0.12.1 | MIT OR Apache-2.0 | `digest` |
| `crypto-common` | 0.2.2 | MIT OR Apache-2.0 | `digest` |
| `const-oid` | 0.10.3 | Apache-2.0 OR MIT | `digest` |
| `hybrid-array` | 0.4.15 | MIT OR Apache-2.0 | `digest`, `block-buffer`, `crypto-common` |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 | `hybrid-array` |
| `serde` | 1.0.229 | MIT OR Apache-2.0 | `serde_json` |
| `serde_core` | 1.0.229 | MIT OR Apache-2.0 | `serde`, `serde_json` |
| `serde_derive` | 1.0.229 | MIT OR Apache-2.0 | `serde` (proc macro, build time only) |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | `serde_derive` (build time only) |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | `serde_derive` (build time only) |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | `serde_derive` (build time only) |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | `proc-macro2`, `syn` |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 | `serde_json` |
| `memchr` | 2.8.4 | Unlicense OR MIT | `serde_json` |
| `zmij` | 1.0.23 | MIT | `serde_json` |

Every license above allows use under MIT or Apache-2.0 terms (no GPL in the tree).
