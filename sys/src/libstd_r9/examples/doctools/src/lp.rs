//! `lp` and `postscript` printing helpers: `lpsend`, `lpdsend`,
//! `lpdaemon` and `tonet`.  Spooling is ordinary files so it works over
//! any r9 namespace.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static JOB_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub destination: String,
    pub spool_path: PathBuf,
}

fn next_id() -> String {
    let sequence = JOB_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{}-{sequence}", std::process::id())
}

fn split_header(data: &[u8]) -> (&[u8], &[u8]) {
    let marker = b"\n---\n";
    if let Some(position) = data.windows(marker.len()).position(|window| window == marker) {
        (&data[..position], &data[position + marker.len()..])
    } else {
        (&[], data)
    }
}

fn header_field<'a>(header: &'a [u8], prefix: &str) -> Option<&'a str> {
    let text = std::str::from_utf8(header).ok()?;
    text.lines().find_map(|line| line.strip_prefix(prefix)).map(str::trim)
}

/// Queue a job in `spool`.
pub fn lpsend(spool: &Path, destination: &str, name: &str, data: &[u8]) -> io::Result<Job> {
    fs::create_dir_all(spool)?;
    let id = next_id();
    let path = spool.join(format!("{id}.job"));
    let mut mut_job = Vec::new();
    mut_job.extend_from_slice(format!("J{id}\nN{name}\nD{destination}\n---\n").as_bytes());
    mut_job.extend_from_slice(data);
    fs::write(&path, &mut_job)?;
    Ok(Job { id, name: name.to_string(), destination: destination.to_string(), spool_path: path })
}

/// The LPD spelling: a control record beside a data file.
pub fn lpdsend(spool: &Path, destination: &str, name: &str, data: &[u8]) -> io::Result<Job> {
    fs::create_dir_all(spool)?;
    let id = next_id();
    let control = spool.join(format!("cf{id}"));
    let data_path = spool.join(format!("df{id}"));
    fs::write(&control, format!("Hr9\nP{name}\nD{destination}\n"))?;
    fs::write(&data_path, data)?;
    let job_path = spool.join(format!("{id}.lpd"));
    fs::write(&job_path, format!("cf{id}\ndf{id}\n"))?;
    Ok(Job { id, name: name.to_string(), destination: destination.to_string(), spool_path: job_path })
}

/// Take every queued job in `spool`, write it to `output`, and report it.
pub fn lpdaemon(spool: &Path, output: &Path) -> io::Result<Vec<Job>> {
    fs::create_dir_all(output)?;
    let mut printed = Vec::new();
    if !spool.exists() {
        return Ok(printed);
    }
    for entry in fs::read_dir(spool)? {
        let entry = entry?;
        let path = entry.path();
        let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("");
        if extension == "job" {
            let bytes = fs::read(&path)?;
            let (header, body) = split_header(&bytes);
            let id = header_field(header, "J").unwrap_or("unknown").to_string();
            let name = header_field(header, "N").unwrap_or("print job").to_string();
            let destination = header_field(header, "D").unwrap_or("lp").to_string();
            fs::write(output.join(format!("{id}.ps")), body)?;
            fs::remove_file(&path)?;
            printed.push(Job {
                id,
                name,
                destination,
                spool_path: path,
            });
        } else if extension == "lpd" {
            let listing = fs::read_to_string(&path)?;
            let mut body = Vec::new();
            for line in listing.lines() {
                if let Some(data_file) = line.strip_prefix("df") {
                    body.extend_from_slice(&fs::read(spool.join(format!("df{data_file}")))?);
                }
            }
            let id = path.file_stem().and_then(|value| value.to_str()).unwrap_or("unknown").to_string();
            fs::write(output.join(format!("{id}.ps")), &body)?;
            fs::remove_file(&path)?;
            printed.push(Job {
                id,
                name: "lpd job".into(),
                destination: "lp".into(),
                spool_path: path,
            });
        }
    }
    Ok(printed)
}

/// Text destined for a network printer: PostScript plus an LPD control
/// record naming the queue.
pub fn tonet(text: &str, title: &str, queue: &str) -> String {
    let postscript = crate::postscript::text2post(text, title);
    format!("%%LPD queue {queue}\n{postscript}")
}

#[cfg(test)]
mod tests {
    use super::{lpdaemon, lpdsend, lpsend, tonet};
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("r9-doctools-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn lpsend_queues_and_the_daemon_prints() {
        let spool = temp_dir("spool");
        let output = temp_dir("out");
        let job = lpsend(&spool, "lj", "report", b"%!PS\nhello\n").unwrap();
        assert!(job.spool_path.exists());
        let printed = lpdaemon(&spool, &output).unwrap();
        assert_eq!(printed.len(), 1);
        assert_eq!(printed[0].name, "report");
        let printed_data = fs::read(output.join(format!("{}.ps", job.id))).unwrap();
        assert_eq!(printed_data, b"%!PS\nhello\n");
        assert!(!job.spool_path.exists());
        assert!(lpdaemon(&spool, &output).unwrap().is_empty());
    }

    #[test]
    fn lpdsend_writes_control_and_data_files() {
        let spool = temp_dir("lpd");
        let output = temp_dir("lpd-out");
        let job = lpdsend(&spool, "ps", "memo", b"data").unwrap();
        let printed = lpdaemon(&spool, &output).unwrap();
        assert_eq!(printed.len(), 1);
        assert_eq!(fs::read(output.join(format!("{}.ps", job.id))).unwrap(), b"data");
    }

    #[test]
    fn tonet_wraps_postscript_with_a_queue_header() {
        let output = tonet("hello", "title", "lj");
        assert!(output.starts_with("%%LPD queue lj\n%!PS-Adobe"));
        assert!(output.contains("showpage"));
    }
}
