# Input manifest (`pseudobsd-pkg create --manifest FILE`)

A small JSON object that describes one package. The file list is not in it: it comes from the
staging directory given as `--root`.

## Keys

| Key | Required | Meaning |
|-----|----------|---------|
| `name` | yes | Package name. No `/` or spaces. |
| `version` | yes | Package version. No `/` or spaces. |
| `comment` | yes | One-line description. |
| `desc` | yes | Longer description (may contain newlines and non-ASCII; stored url-encoded as pkg does). |
| `maintainer` | yes | Maintainer, e.g. an e-mail address. |
| `licenses` | yes | Array of SPDX identifiers, at least one (psshd #147 Decision 3). |
| `licenselogic` | no | `single`, `or` or `and`. Default: `single` for one license, `or` for several. |
| `origin` | no | pkg's `origin` (category/name). Default `local/<name>`. |
| `www` | no | Home page URL. Default `UNKNOWN` (what pkg itself writes when it has none). |
| `prefix` | no | Absolute install prefix. Default `/usr/local`, or `/data/pseudobsd` with `--ps5` (or any ABI starting `PseudoBSD:`). |
| `dirs` | no | Array of directories the package owns, relative to the prefix (e.g. `share/hello`). Each must exist as a directory in the staging tree. Only these directories get `directories` entries and archive members; other directories in the staging tree are created implicitly on install and are not owned. |

Unknown keys are an error (a typo should not be silently ignored).

## Staging directory

`--root DIR` contents map onto the prefix: `DIR/bin/hello` is packaged as
`<prefix>/bin/hello`, so every file lies under the prefix.

- Regular files and symlinks are packaged; anything else (sockets, devices) is an error.
- Symlink targets must be relative (an absolute target is an error): pkg's checksum of an
  absolute target has a quirk we do not reproduce.
- A file's mode comes from the staging file (`perm`, four octal digits, e.g. `0755`).
  Ownership is always `root` / `wheel`, with uid/gid 0 in the archive.
- `flatsize` is the sum of file sizes (a symlink counts its target length), each hardlinked
  inode once.
- A staging tree with no files is an error.

## Example

```json
{
  "name": "hello",
  "version": "1.0",
  "comment": "Says hello",
  "desc": "A one-line shell script.",
  "maintainer": "alice@example.org",
  "www": "https://example.org/hello",
  "licenses": ["MIT"],
  "dirs": ["share/hello"]
}
```

```
pseudobsd-pkg create --manifest hello.json --root stage/ --output out/          # FreeBSD:14:amd64
pseudobsd-pkg create --manifest hello.json --root stage/ --output out/ --ps5    # PseudoBSD:1:amd64
```
