//! URL parsing and relative reference resolution.

pub const MAX_URL_LEN: usize = 8192;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl Url {
    /// Parse an absolute `http://` or `https://` URL, rejecting CRLF and
    /// out-of-bounds input.
    pub fn parse(input: &str) -> Result<Url, String> {
        validate_url_text(input)?;
        let colon = input.find(':').ok_or_else(|| "url: missing scheme".to_string())?;
        let scheme_raw = &input[..colon];
        if !valid_scheme(scheme_raw) {
            return Err(format!("url: invalid scheme {scheme_raw:?}"));
        }
        let scheme = scheme_raw.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(format!("url: unsupported scheme {scheme}"));
        }
        let rest = &input[colon + 1..];
        let authority_and_rest = rest.strip_prefix("//").ok_or_else(|| "url: missing //".to_string())?;
        let authority_end = authority_and_rest
            .find(['/', '?', '#'])
            .unwrap_or(authority_and_rest.len());
        let authority = &authority_and_rest[..authority_end];
        if authority.is_empty() {
            return Err("url: empty host".into());
        }
        if authority.contains('@') {
            return Err("url: userinfo not supported".into());
        }
        let (host_raw, port) = match authority.rsplit_once(':') {
            Some((host, port_text)) => {
                if host.is_empty() {
                    return Err("url: empty host".into());
                }
                if port_text.is_empty() {
                    return Err("url: empty port".into());
                }
                let port: u16 = port_text.parse().map_err(|_| format!("url: bad port {port_text:?}"))?;
                if port == 0 {
                    return Err("url: port 0".into());
                }
                (host, Some(port))
            }
            None => (authority, None),
        };
        if !valid_host(host_raw) {
            return Err(format!("url: bad host {host_raw:?}"));
        }
        let host = host_raw.to_ascii_lowercase();
        let after_authority = &authority_and_rest[authority_end..];
        let (without_fragment, fragment) = match after_authority.split_once('#') {
            Some((before, fragment)) => (before, Some(fragment.to_string())),
            None => (after_authority, None),
        };
        let (path_raw, query) = match without_fragment.split_once('?') {
            Some((path, query)) => (path, Some(query.to_string())),
            None => (without_fragment, None),
        };
        let path = if path_raw.is_empty() { "/".to_string() } else { path_raw.to_string() };
        Ok(Url { scheme, host, port, path, query, fragment })
    }

    /// Resolve `reference` against this absolute base URL.
    pub fn resolve(base: &Url, reference: &str) -> Result<Url, String> {
        validate_url_text(reference)?;
        if has_scheme(reference) {
            return Url::parse(reference);
        }
        if let Some(rest) = reference.strip_prefix("//") {
            return Url::parse(&format!("{}://{}", base.scheme, rest));
        }
        let (without_fragment, fragment) = match reference.split_once('#') {
            Some((before, fragment)) => (before, Some(fragment.to_string())),
            None => (reference, None),
        };
        let (path_ref, query_ref) = match without_fragment.split_once('?') {
            Some((path, query)) => (path, Some(query.to_string())),
            None => (without_fragment, None),
        };
        let (path, query) = if path_ref.is_empty() {
            let query = match query_ref {
                Some(query) => Some(query),
                None => base.query.clone(),
            };
            (base.path.clone(), query)
        } else if path_ref.starts_with('/') {
            (normalize_path(path_ref), query_ref)
        } else {
            let directory = match base.path.rfind('/') {
                Some(index) => &base.path[..=index],
                None => "/",
            };
            let merged = format!("{directory}{path_ref}");
            (normalize_path(&merged), query_ref)
        };
        Ok(Url {
            scheme: base.scheme.clone(),
            host: base.host.clone(),
            port: base.port,
            path,
            query,
            fragment,
        })
    }

    pub fn port_or_default(&self) -> u16 {
        self.port.unwrap_or(if self.scheme == "https" { 443 } else { 80 })
    }

    pub fn port_string(&self) -> String {
        self.port_or_default().to_string()
    }

    pub fn host_header(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{}", self.host, port),
            None => self.host.clone(),
        }
    }

    pub fn request_target(&self) -> String {
        match &self.query {
            Some(query) => format!("{}?{}", self.path, query),
            None => self.path.clone(),
        }
    }

    pub fn canonical(&self) -> String {
        let mut out = format!("{}://{}", self.scheme, self.host);
        if let Some(port) = self.port {
            out.push(':');
            out.push_str(&port.to_string());
        }
        out.push_str(&self.path);
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            out.push('#');
            out.push_str(fragment);
        }
        out
    }
}

/// Reject CRLF/control/space and over-long URL text before any parsing.
pub fn validate_url_text(input: &str) -> Result<(), String> {
    if input.len() > MAX_URL_LEN {
        return Err(format!("url: longer than {MAX_URL_LEN} bytes"));
    }
    if input.contains('\r') || input.contains('\n') {
        return Err("url: contains CRLF".into());
    }
    for byte in input.bytes() {
        if byte <= 0x20 || byte == 0x7f {
            return Err("url: invalid character (control or space)".into());
        }
    }
    Ok(())
}

fn valid_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else { return false };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn has_scheme(input: &str) -> bool {
    let Some(colon) = input.find(':') else { return false };
    if input[..colon].contains(['/', '?', '#']) {
        return false;
    }
    valid_scheme(&input[..colon])
}

fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 255 {
        return false;
    }
    if host.contains(['[', ']', ':', '@', '/', '?', '#']) {
        return false;
    }
    host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn normalize_path(path: &str) -> String {
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return "/".into();
    }
    let mut out = String::from("/");
    out.push_str(&segments.join("/"));
    if trailing {
        out.push('/');
    }
    out
}
