//! The parts of Harvey `libplumb` sam and samterm use: the message format.
//!
//! ```text
//! src\n dst\n wdir\n type\n attr\n ndata\n data
//! ```

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plumbmsg {
    pub src: String,
    pub dst: String,
    pub wdir: String,
    pub typ: String,
    pub attr: Vec<(String, String)>,
    pub data: Vec<u8>,
}

fn quote(v: &str) -> String {
    if !v.is_empty()
        && !v.chars().any(|c| c == ' ' || c == '\t' || c == '\'' || c == '=' || c == '\n')
    {
        return v.to_string();
    }
    format!("'{}'", v.replace('\'', "''"))
}

pub fn packattr(attr: &[(String, String)]) -> String {
    attr.iter().map(|(n, v)| format!("{n}={}", quote(v))).collect::<Vec<_>>().join(" ")
}

/// `plumbunpackattr`: `name=value` pairs, values optionally quoted.
pub fn unpackattr(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] == ' ' || b[i] == '\t') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let mut name = String::new();
        while i < b.len() && b[i] != '=' && b[i] != ' ' && b[i] != '\t' {
            name.push(b[i]);
            i += 1;
        }
        if i >= b.len() || b[i] != '=' {
            continue;
        }
        i += 1;
        let mut value = String::new();
        if i < b.len() && b[i] == '\'' {
            i += 1;
            while i < b.len() {
                if b[i] == '\'' {
                    if i + 1 < b.len() && b[i + 1] == '\'' {
                        value.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                value.push(b[i]);
                i += 1;
            }
        } else {
            while i < b.len() && b[i] != ' ' && b[i] != '\t' {
                value.push(b[i]);
                i += 1;
            }
        }
        out.push((name, value));
    }
    out
}

pub fn lookup<'a>(attr: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attr.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

pub fn pack(m: &Plumbmsg) -> Vec<u8> {
    let mut b = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        m.src,
        m.dst,
        m.wdir,
        m.typ,
        packattr(&m.attr),
        m.data.len()
    )
    .into_bytes();
    b.extend_from_slice(&m.data);
    b
}

pub fn unpack(buf: &[u8]) -> Option<Plumbmsg> {
    let mut lines = Vec::new();
    let mut i = 0;
    for _ in 0..6 {
        let j = buf[i..].iter().position(|&c| c == b'\n')? + i;
        lines.push(String::from_utf8_lossy(&buf[i..j]).into_owned());
        i = j + 1;
    }
    let n: usize = lines[5].trim().parse().ok()?;
    let data = buf.get(i..i + n)?.to_vec();
    Some(Plumbmsg {
        src: lines[0].clone(),
        dst: lines[1].clone(),
        wdir: lines[2].clone(),
        typ: lines[3].clone(),
        attr: unpackattr(&lines[4]),
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trips() {
        let m = Plumbmsg {
            src: "sam".into(),
            dst: String::new(),
            wdir: "/usr/glenda".into(),
            typ: "text".into(),
            attr: vec![("click".into(), "3".into()), ("addr".into(), "a b".into())],
            data: b"lib/profile".to_vec(),
        };
        let b = pack(&m);
        assert!(b.starts_with(b"sam\n\n/usr/glenda\ntext\nclick=3 addr='a b'\n11\nlib/profile"));
        assert_eq!(unpack(&b), Some(m));
    }
}
