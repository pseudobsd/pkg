//! `pkg`: the PseudoBSD package tool (implementation name `pseudobsd-pkg`; `pkg` is its command
//! alias on the console).

use std::path::PathBuf;

// Link psshd's PS5 runtime glue (src/platform/) into the PS5 build; an unnamed dependency is
// not linked at all (psshd tools/package-kit/README.md).
#[cfg(target_vendor = "sie")]
use psshd as _;
use std::process::ExitCode;

use pseudobsd_pkg::create::{CreateOptions, InputManifest, create_package};
use pseudobsd_pkg::db::Db;
use pseudobsd_pkg::install::{OWN_ABI, info_all, info_lines, install_file, list_lines};
use pseudobsd_pkg::remove::remove_package;
use pseudobsd_pkg::{DEFAULT_ABI, PS5_ABI};

const USAGE: &str = "\
usage: pkg <command> [options]

commands:
  create --manifest FILE --root DIR [--output DIR] [--ps5 | --abi ABI]
      Build <name>-<version>.pkg from the staging directory DIR and the input
      manifest FILE (see docs/input-manifest.md).
        --output DIR   directory for the .pkg file (default: current directory)
        --ps5          set the ABI to PseudoBSD:1:amd64 (default ABI: FreeBSD:14:amd64)
        --abi ABI      set any other ABI string
  install FILE
      Verify and install a package file. Refuses unless the package abi equals this
      installer's abi. Installing a package that is already installed replaces it.
  info [NAME]
      With no NAME, list the installed packages with their comments; with a NAME,
      show that package. An unknown NAME is an error.
  list
      Show name, version and license of each installed package.
  remove NAME
      Delete the files the installed package NAME registered, then the directories it
      created or owns that are now empty, then its database entry. A file that is
      already missing is a warning. An unknown NAME is an error and nothing is touched.

options of install, info, list and remove:
  --prefix DIR   the install root (default /): a package file /usr/local/bin/x lands
                 at DIR/usr/local/bin/x
  --db-dir DIR   the package database, an absolute path under the install root (default:
                 /data/pseudobsd/var/db/pkg on PseudoBSD, /var/db/pseudobsd-pkg elsewhere)
";

fn create(args: &[String]) -> Result<(), String> {
    let (mut manifest, mut root, mut output) = (None, None, PathBuf::from("."));
    let mut abi: Option<String> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |what: &str| it.next().cloned().ok_or(format!("{what} needs a value"));
        match a.as_str() {
            "--manifest" => manifest = Some(PathBuf::from(val("--manifest")?)),
            "--root" => root = Some(PathBuf::from(val("--root")?)),
            "--output" => output = PathBuf::from(val("--output")?),
            "--abi" => {
                if abi.is_some() {
                    return Err("give only one of --ps5 and --abi".into());
                }
                abi = Some(val("--abi")?);
            }
            "--ps5" => {
                if abi.is_some() {
                    return Err("give only one of --ps5 and --abi".into());
                }
                abi = Some(PS5_ABI.to_owned());
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    let manifest = manifest.ok_or("create needs --manifest FILE")?;
    let root = root.ok_or("create needs --root DIR")?;
    let text =
        std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let input = InputManifest::from_json(&text).map_err(|e| e.to_string())?;
    let opts = CreateOptions {
        abi: abi.unwrap_or_else(|| DEFAULT_ABI.to_owned()),
    };
    let built = create_package(&input, &root, &opts).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&output).map_err(|e| format!("{}: {e}", output.display()))?;
    let out = output.join(&built.file_name);
    std::fs::write(&out, &built.bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "{} ({}, abi {})",
        out.display(),
        built.manifest.version,
        built.manifest.abi
    );
    Ok(())
}

/// What `[--prefix DIR] [--db-dir DIR] [positional]` may take after the options.
#[derive(Clone, Copy, PartialEq)]
enum Positional {
    None,
    Optional,
    Required,
}

/// Parse the arguments of install, info, list and remove.
fn db_args(args: &[String], want: Positional) -> Result<(Db, Option<String>), String> {
    let mut root = PathBuf::from("/");
    let (mut db_dir, mut pos) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--prefix" => root = PathBuf::from(it.next().ok_or("--prefix needs a value")?),
            "--db-dir" => db_dir = Some(it.next().ok_or("--db-dir needs a value")?),
            o if o.starts_with("--") => return Err(format!("unknown option {o}")),
            p if want != Positional::None && pos.is_none() => pos = Some(p.to_owned()),
            p => return Err(format!("unexpected argument {p}")),
        }
    }
    if want == Positional::Required && pos.is_none() {
        return Err("needs a package file (install) or a package name (remove)".into());
    }
    let db = Db::new(&root, db_dir.map(String::as_str)).map_err(|e| e.to_string())?;
    Ok((db, pos))
}

fn install(args: &[String]) -> Result<(), String> {
    let (db, file) = db_args(args, Positional::Required)?;
    let file = PathBuf::from(file.unwrap());
    let inst = install_file(&file, &db, OWN_ABI).map_err(|e| e.to_string())?;
    let m = &inst.manifest;
    match inst.replaced {
        Some(v) => println!("{} {} installed (replaced {v})", m.name, m.version),
        None => println!("{} {} installed", m.name, m.version),
    }
    Ok(())
}

fn info(args: &[String]) -> Result<(), String> {
    let (db, name) = db_args(args, Positional::Optional)?;
    let lines = match name {
        Some(n) => info_lines(&db, &n),
        None => info_all(&db),
    };
    for l in lines.map_err(|e| e.to_string())? {
        println!("{l}");
    }
    Ok(())
}

fn list(args: &[String]) -> Result<(), String> {
    let (db, _) = db_args(args, Positional::None)?;
    for l in list_lines(&db).map_err(|e| e.to_string())? {
        println!("{l}");
    }
    Ok(())
}

fn remove(args: &[String]) -> Result<(), String> {
    let (db, name) = db_args(args, Positional::Required)?;
    let r = remove_package(&name.unwrap(), &db).map_err(|e| e.to_string())?;
    for w in &r.warnings {
        eprintln!("pkg remove: warning: {w}");
    }
    println!("{} {} removed", r.manifest.name, r.manifest.version);
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("create") => match create(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("pkg create: {e}");
                ExitCode::from(1)
            }
        },
        Some(c @ ("install" | "info" | "list" | "remove")) => {
            let r = match c {
                "install" => install(&args[1..]),
                "info" => info(&args[1..]),
                "list" => list(&args[1..]),
                _ => remove(&args[1..]),
            };
            match r {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("pkg {c}: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("-h" | "--help" | "help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
