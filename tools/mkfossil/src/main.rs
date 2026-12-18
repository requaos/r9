#![forbid(unsafe_code)]

use std::path::PathBuf;

use mkfossil::{DEFAULT_BUDGET_MIB, pack_with_index};

const USAGE: &str = "usage: mkfossil --from <stage_dir> --out <fossil.img> --size-mib <N> [--index-out <isect.img> --index-mib <M>] [--budget-mib <B>] [--verify]";

fn main() {
    if let Err(error) = run() {
        eprintln!("mkfossil: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), mkfossil::Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut from: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut size_mib: Option<u64> = None;
    let mut budget_mib = DEFAULT_BUDGET_MIB;
    let mut index_out: Option<PathBuf> = None;
    let mut index_mib: Option<u64> = None;
    let mut run_verify = false;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--from" => {
                index += 1;
                from = Some(PathBuf::from(
                    args.get(index)
                        .ok_or_else(|| mkfossil::Error::Message("--from needs a path".into()))?,
                ));
            }
            "--out" => {
                index += 1;
                out = Some(PathBuf::from(
                    args.get(index)
                        .ok_or_else(|| mkfossil::Error::Message("--out needs a path".into()))?,
                ));
            }
            "--size-mib" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| mkfossil::Error::Message("--size-mib needs a number".into()))?;
                size_mib = Some(value.parse::<u64>().map_err(|_| {
                    mkfossil::Error::Message(format!("invalid --size-mib value: {value}"))
                })?);
            }
            "--budget-mib" => {
                index += 1;
                let value = args.get(index).ok_or_else(|| {
                    mkfossil::Error::Message("--budget-mib needs a number".into())
                })?;
                budget_mib = value.parse::<u64>().map_err(|_| {
                    mkfossil::Error::Message(format!("invalid --budget-mib value: {value}"))
                })?;
            }
            "--index-out" => {
                index += 1;
                index_out = Some(PathBuf::from(args.get(index).ok_or_else(|| {
                    mkfossil::Error::Message("--index-out needs a path".into())
                })?));
            }
            "--index-mib" => {
                index += 1;
                let value = args.get(index).ok_or_else(|| {
                    mkfossil::Error::Message("--index-mib needs a number".into())
                })?;
                index_mib = Some(value.parse::<u64>().map_err(|_| {
                    mkfossil::Error::Message(format!("invalid --index-mib value: {value}"))
                })?);
            }
            "--verify" => run_verify = true,
            other => {
                return Err(mkfossil::Error::Message(format!("unknown argument {other}\n{USAGE}")));
            }
        }
        index += 1;
    }
    let from = from.ok_or_else(|| mkfossil::Error::Message(format!("missing --from\n{USAGE}")))?;
    let out = out.ok_or_else(|| mkfossil::Error::Message(format!("missing --out\n{USAGE}")))?;
    let size_mib =
        size_mib.ok_or_else(|| mkfossil::Error::Message(format!("missing --size-mib\n{USAGE}")))?;
    if size_mib < mkfossil::MIN_SIZE_MIB {
        return Err(mkfossil::Error::Message(format!(
            "--size-mib must be at least {} MiB (got {size_mib})",
            mkfossil::MIN_SIZE_MIB
        )));
    }
    let index = match (&index_out, index_mib) {
        (Some(path), Some(mib)) => Some((path.as_path(), mib)),
        (None, None) => None,
        _ => {
            return Err(mkfossil::Error::Message(
                "--index-out and --index-mib must be given together".into(),
            ));
        }
    };
    let stats = pack_with_index(&from, &out, size_mib, budget_mib, index, run_verify)?;
    println!(
        "mkfossil: packed {} dirs, {} files ({} B) into {} ({} MiB)",
        stats.dirs,
        stats.files,
        stats.bytes,
        out.display(),
        size_mib
    );
    Ok(())
}
