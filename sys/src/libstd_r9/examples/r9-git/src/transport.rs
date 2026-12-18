//! Pure-Rust Git transports (no C curl/openssl):
//! - local `file://` paths are handled in `commands`
//! - `git://` over `std::net::TcpStream`
//! - `http://` over pure-Rust HTTP or webfs `/mnt/web`
//! - `ssh://` / `r9cpu://` over subprocess `#|` pipes

#![forbid(unsafe_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::git::Oid;
use crate::repo::Repository;

pub fn clone_remote(url: &str, dest: &Path, cache_mib: u64) -> Result<(), String> {
    let dst = Repository::init_with_cache_mib(dest, cache_mib)?;
    dst.set_config_value("remote \"origin\"", "url", url)?;
    dst.set_config_value(
        "remote \"origin\"",
        "fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    )?;
    fetch_remote(&dst, "origin", url, None)?;
    // Pick a remote branch (origin/HEAD if present, else first).
    let mut branch = None;
    if let Ok(Some(head)) = dst.resolve_ref("refs/remotes/origin/HEAD") {
        if let Some(head_oid) = dst.resolve_ref(&format!("refs/remotes/origin/HEAD"))? {
            let _ = head;
            let _ = head_oid;
        }
    }
    let rd = fs::read_dir(dst.git_dir.join("refs/remotes/origin"));
    if let Ok(rd) = rd {
        let mut names: Vec<String> = Vec::new();
        for ent in rd.flatten() {
            if let Some(name) = ent.file_name().to_str() {
                if name != "HEAD" {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        branch = names.into_iter().find(|b| b == "main" || b == "master").or_else(|| None);
        if branch.is_none() {
            let mut names2: Vec<String> = Vec::new();
            if let Ok(rd2) = fs::read_dir(dst.git_dir.join("refs/remotes/origin")) {
                for ent in rd2.flatten() {
                    if let Some(name) = ent.file_name().to_str() {
                        if name != "HEAD" {
                            names2.push(name.to_string());
                        }
                    }
                }
            }
            names2.sort();
            branch = names2.into_iter().next();
        }
    }
    let Some(branch) = branch else {
        return Err("remote has no branches".to_string());
    };
    let oid = dst
        .resolve_ref(&format!("refs/remotes/origin/{branch}"))?
        .ok_or_else(|| "remote branch missing".to_string())?;
    dst.update_ref(&branch, oid)?;
    dst.set_head_symbolic(&branch)?;
    let files = dst.commit_files(oid)?;
    dst.checkout_files(&files, &[])?;
    Ok(())
}

pub fn fetch_remote(
    repo: &Repository,
    remote: &str,
    url: &str,
    branch_hint: Option<&str>,
) -> Result<(), String> {
    if url.starts_with("git://") {
        let parsed = parse_git_url(url)?;
        let mut stream = TcpStream::connect((parsed.host.as_str(), parsed.port))
            .map_err(|e| format!("connect {}:{}: {e}", parsed.host, parsed.port))?;
        let refs = git_upload_pack_refs(&mut stream, &parsed)?;
        let wanted: Vec<(Oid, String)> = refs
            .iter()
            .filter(|(_, name)| {
                name.starts_with("refs/heads/")
                    && branch_hint
                        .map(|h| name == &format!("refs/heads/{h}"))
                        .unwrap_or(true)
            })
            .cloned()
            .collect();
        if wanted.is_empty() {
            return Err("remote advertised no matching heads".to_string());
        }
        let want_oids: Vec<Oid> = wanted.iter().map(|(o, _)| *o).collect();
        let pack = git_fetch_pack_tcp(&mut stream, &want_oids)?;
        crate::pack::import_pack_bytes(&repo.pack_dir(), &pack)?;
        for (oid, name) in wanted {
            if let Some(branch) = name.strip_prefix("refs/heads/") {
                repo.update_ref(&format!("refs/remotes/{remote}/{branch}"), oid)?;
                println!(" * [new ref] {remote}/{branch} -> {}", oid.short_hex(7));
            }
        }
        return Ok(());
    }
    if url.starts_with("http://") {
        let pack_and_refs = http_upload_pack(url, branch_hint)?;
        crate::pack::import_pack_bytes(&repo.pack_dir(), &pack_and_refs.1)?;
        for (branch, oid) in pack_and_refs.0 {
            repo.update_ref(&format!("refs/remotes/{remote}/{branch}"), oid)?;
            println!(" * [new ref] {remote}/{branch} -> {}", oid.short_hex(7));
        }
        return Ok(());
    }
    if url.starts_with("ssh://") || url.starts_with("r9cpu://") {
        return fetch_subprocess(repo, remote, url, branch_hint);
    }
    Err(format!("unsupported transport for {url}"))
}

struct GitUrl {
    host: String,
    port: u16,
    path: String,
}

fn parse_git_url(url: &str) -> Result<GitUrl, String> {
    let rest = url
        .strip_prefix("git://")
        .ok_or_else(|| "not a git:// url".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().map_err(|_| "bad port".to_string())?),
        None => (authority.to_string(), 9418u16),
    };
    if host.is_empty() {
        return Err("empty git:// host".to_string());
    }
    Ok(GitUrl {
        host,
        port,
        path: path.to_string(),
    })
}

fn write_pkt_line(w: &mut impl Write, line: &[u8]) -> Result<(), String> {
    let len = line.len() + 4;
    write!(w, "{:04x}", len).map_err(|e| e.to_string())?;
    w.write_all(line).map_err(|e| e.to_string())
}

fn write_flush(w: &mut impl Write) -> Result<(), String> {
    w.write_all(b"0000").map_err(|e| e.to_string())
}

fn read_pkt_line(r: &mut impl Read) -> Result<Option<Vec<u8>>, String> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf).map_err(|e| format!("read pkt len: {e}"))?;
    let len_str = std::str::from_utf8(&len_buf).map_err(|_| "bad pkt len".to_string())?;
    let len = usize::from_str_radix(len_str, 16).map_err(|_| "bad pkt len hex".to_string())?;
    if len == 0 {
        return Ok(None); // flush
    }
    if len < 4 {
        return Ok(Some(Vec::new()));
    }
    let mut data = vec![0u8; len - 4];
    r.read_exact(&mut data).map_err(|e| format!("read pkt body: {e}"))?;
    Ok(Some(data))
}

fn parse_ref_advertisement(lines: &[Vec<u8>]) -> Vec<(Oid, String)> {
    let mut refs = Vec::new();
    for line in lines {
        let text = String::from_utf8_lossy(line);
        let text = text.trim_end_matches('\n');
        if text.starts_with('#') || text.is_empty() {
            continue;
        }
        let before_caps = text.split('\0').next().unwrap_or(text);
        if let Some((oid_text, name)) = before_caps.split_once(' ') {
            if let Ok(oid) = Oid::from_hex(oid_text.trim()) {
                refs.push((oid, name.trim().to_string()));
            }
        }
    }
    refs
}

fn git_upload_pack_refs(stream: &mut TcpStream, url: &GitUrl) -> Result<Vec<(Oid, String)>, String> {
    let request = format!(
        "git-upload-pack {}\0host={}\0",
        url.path, url.host
    );
    write_pkt_line(stream, request.as_bytes())?;
    stream.flush().map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    while let Some(line) = read_pkt_line(stream)? {
        lines.push(line);
    }
    Ok(parse_ref_advertisement(&lines))
}

fn git_fetch_pack_tcp(stream: &mut TcpStream, wants: &[Oid]) -> Result<Vec<u8>, String> {
    for oid in wants {
        write_pkt_line(stream, format!("want {}\n", oid.to_hex()).as_bytes())?;
    }
    write_flush(stream)?;
    write_pkt_line(stream, b"done\n")?;
    stream.flush().map_err(|e| e.to_string())?;
    // Read pkt-line NAK/ACK, then the raw PACK stream.
    let _ = read_pkt_line(stream);
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).map_err(|e| format!("read pack: {e}"))?;
    extract_pack_bytes(&buf)
}

fn extract_pack_bytes(buf: &[u8]) -> Result<Vec<u8>, String> {
    let pos = buf
        .windows(4)
        .position(|w| w == b"PACK")
        .ok_or_else(|| "no PACK stream in response".to_string())?;
    Ok(buf[pos..].to_vec())
}

struct HttpUrl {
    host: String,
    port: u16,
    path: String,
}

fn parse_http_url(url: &str) -> Result<HttpUrl, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "not an http:// url".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().map_err(|_| "bad http port".to_string())?),
        None => (authority.to_string(), 80u16),
    };
    Ok(HttpUrl {
        host,
        port,
        path: path.trim_end_matches('/').to_string(),
    })
}

fn http_request(
    url: &HttpUrl,
    method: &str,
    path_suffix: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> Result<Vec<u8>, String> {
    let mut stream = TcpStream::connect((url.host.as_str(), url.port))
        .map_err(|e| format!("connect http {}:{}: {e}", url.host, url.port))?;
    let mut req = format!(
        "{method} {}{path_suffix} HTTP/1.1\r\nHost: {}\r\nUser-Agent: r9-git/0.1\r\nConnection: close\r\n",
        url.path, url.host
    );
    if let Some(ct) = content_type {
        req.push_str(&format!(
            "Content-Type: {ct}\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|e| e.to_string())?;
    }
    stream.flush().map_err(|e| e.to_string())?;
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).map_err(|e| e.to_string())?;
    let header_end = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "http response missing headers".to_string())?;
    let headers = String::from_utf8_lossy(&resp[..header_end]);
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.contains(" 200 ") {
        return Err(format!("http error: {status_line}"));
    }
    let mut body = resp[header_end + 4..].to_vec();
    if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        body = decode_chunked(&body)?;
    }
    Ok(body)
}

fn decode_chunked(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let line_end = data[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "chunked response truncated".to_string())?
            + pos;
        let size_str = String::from_utf8_lossy(&data[pos..line_end]);
        let size = usize::from_str_radix(size_str.trim().split(';').next().unwrap_or("0"), 16)
            .map_err(|_| "bad chunk size".to_string())?;
        pos = line_end + 2;
        if size == 0 {
            break;
        }
        if pos + size > data.len() {
            return Err("chunk past response end".to_string());
        }
        out.extend_from_slice(&data[pos..pos + size]);
        pos += size + 2;
    }
    Ok(out)
}

fn http_upload_pack(
    url: &str,
    branch_hint: Option<&str>,
) -> Result<(Vec<(String, Oid)>, Vec<u8>), String> {
    let parsed = parse_http_url(url)?;
    let info = http_request(
        &parsed,
        "GET",
        "/info/refs?service=git-upload-pack",
        None,
        &[],
    )?;
    let mut pos = 0usize;
    let mut lines = Vec::new();
    while pos + 4 <= info.len() {
        let len = usize::from_str_radix(
            std::str::from_utf8(&info[pos..pos + 4]).unwrap_or("0000"),
            16,
        )
        .unwrap_or(0);
        if len < 4 {
            pos += 4;
            if len == 0 {
                if lines.iter().any(|l: &Vec<u8>| !l.starts_with(b"#")) {
                    break;
                }
                continue;
            }
            continue;
        }
        let end = (pos + len).min(info.len());
        lines.push(info[pos + 4..end].to_vec());
        pos = end;
    }
    let refs = parse_ref_advertisement(&lines);
    let wanted: Vec<(Oid, String)> = refs
        .iter()
        .filter(|(_, name)| {
            name.starts_with("refs/heads/")
                && branch_hint
                    .map(|h| name == &format!("refs/heads/{h}"))
                    .unwrap_or(true)
        })
        .cloned()
        .collect();
    let first = wanted
        .first()
        .ok_or_else(|| "remote advertised no matching heads".to_string())?;
    let mut body = Vec::new();
    write_pkt_line(&mut body, format!("want {}\n", first.0.to_hex()).as_bytes())?;
    write_flush(&mut body)?;
    write_pkt_line(&mut body, b"done\n")?;
    let resp = http_request(
        &parsed,
        "POST",
        "/git-upload-pack",
        Some("application/x-git-upload-pack-request"),
        &body,
    )?;
    let mut pack_start = None;
    let mut off = 0usize;
    while off + 4 <= resp.len() {
        if &resp[off..off + 4] == b"PACK" {
            pack_start = Some(off);
            break;
        }
        let Ok(s) = std::str::from_utf8(&resp[off..off + 4]) else {
            off += 1;
            continue;
        };
        let Ok(len) = usize::from_str_radix(s, 16) else {
            off += 1;
            continue;
        };
        if len == 0 {
            off += 4;
            continue;
        }
        off += len;
    }
    let pack_start = pack_start.ok_or_else(|| "no PACK in HTTP response".to_string())?;
    let mut updated = Vec::new();
    for (oid, name) in wanted {
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            updated.push((branch.to_string(), oid));
        }
    }
    Ok((updated, resp[pack_start..].to_vec()))
}

fn fetch_subprocess(
    repo: &Repository,
    remote: &str,
    url: &str,
    branch_hint: Option<&str>,
) -> Result<(), String> {
    let (program, rest) = if let Some(rest) = url.strip_prefix("ssh://") {
        ("ssh", rest)
    } else if let Some(rest) = url.strip_prefix("r9cpu://") {
        ("r9cpu", rest)
    } else {
        return Err("not a subprocess transport".to_string());
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host = authority.split(':').next().unwrap_or(authority);
    let mut cmd = Command::new(program);
    if program == "ssh" {
        cmd.arg(host).arg(format!("git-upload-pack '{}'", path));
    } else {
        cmd.arg(host).arg("git-upload-pack").arg(path);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = cmd.spawn().map_err(|e| format!("spawn {program}: {e}"))?;
    let mut stdin = child.stdin.take().ok_or_else(|| "pipe stdin".to_string())?;
    let mut stdout = child.stdout.take().ok_or_else(|| "pipe stdout".to_string())?;
    // git-upload-pack over a pipe speaks directly (no daemon request line).
    let mut lines = Vec::new();
    while let Some(line) = read_pkt_line(&mut stdout)? {
        lines.push(line);
    }
    let refs = parse_ref_advertisement(&lines);
    let wanted: Vec<(Oid, String)> = refs
        .iter()
        .filter(|(_, name)| {
            name.starts_with("refs/heads/")
                && branch_hint
                    .map(|h| name == &format!("refs/heads/{h}"))
                    .unwrap_or(true)
        })
        .cloned()
        .collect();
    if wanted.is_empty() {
        return Err("remote advertised no matching heads".to_string());
    }
    for (oid, _) in &wanted {
        write_pkt_line(&mut stdin, format!("want {}\n", oid.to_hex()).as_bytes())?;
    }
    write_flush(&mut stdin)?;
    write_pkt_line(&mut stdin, b"done\n")?;
    stdin.flush().map_err(|e| e.to_string())?;
    let _ = read_pkt_line(&mut stdout);
    let mut buf = Vec::new();
    stdout.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let pack = extract_pack_bytes(&buf)?;
    crate::pack::import_pack_bytes(&repo.pack_dir(), &pack)?;
    for (oid, name) in wanted {
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            repo.update_ref(&format!("refs/remotes/{remote}/{branch}"), oid)?;
            println!(" * [new ref] {remote}/{branch} -> {}", oid.short_hex(7));
        }
    }
    let _ = child.wait();
    Ok(())
}
