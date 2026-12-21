//! Wi-Fi credential tuples over `proto=pass` (Contract B).

use crate::attr::{AttrKind, AttrList};
use crate::env::Env;
use crate::keyring::Key;
use crate::proto::ProtoKind;
use crate::rpc::CoreCtx;

/// The fixed `service=` value for Wi-Fi credentials.
pub const SERVICE: &str = "wifi";
/// The fixed `user=` value for Wi-Fi credentials.
pub const USER: &str = "wifi";

fn has_control(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn err(msg: &str) -> String {
    format!("wifi: {msg}")
}

/// Whether an attribute list carries the `service=wifi` public marker.
pub fn looks_wifi_key(attr: &AttrList) -> bool {
    attr.0
        .iter()
        .any(|a| a.kind == AttrKind::Nameval && a.name == "service" && a.val == SERVICE)
}

/// Whether a stored key is a Wi-Fi pass key.
pub fn is_wifi_key(key: &Key) -> bool {
    key.proto == ProtoKind::Pass && key.attr.find_val("service") == Some(SERVICE)
}

/// Validate the fixed Wi-Fi public/private attribute shape and return the
/// canonical public and private lists.  Errors never echo private values.
pub fn validate_attrs(attr: &AttrList) -> Result<(AttrList, AttrList), String> {
    let mut proto_count = 0usize;
    let mut service_count = 0usize;
    let mut user_count = 0usize;
    let mut essid_count = 0usize;
    let mut password_count = 0usize;
    let mut essid: Option<&str> = None;
    let mut password: Option<&str> = None;

    for a in &attr.0 {
        if a.kind != AttrKind::Nameval {
            return Err(err("only name=value attributes are allowed"));
        }
        if a.name.starts_with('!') {
            if a.name != "!password" {
                return Err(err("unexpected private attribute"));
            }
            password_count += 1;
            if password_count > 1 {
                return Err(err("duplicate !password"));
            }
            if a.val.is_empty() {
                return Err(err("empty !password"));
            }
            if has_control(&a.val) {
                return Err(err("control character in password"));
            }
            password = Some(a.val.as_str());
            continue;
        }
        match a.name.as_str() {
            "proto" => {
                proto_count += 1;
                if proto_count > 1 {
                    return Err(err("duplicate proto"));
                }
                if a.val != "pass" {
                    return Err(err("proto must be pass"));
                }
            }
            "service" => {
                service_count += 1;
                if service_count > 1 {
                    return Err(err("duplicate service"));
                }
                if a.val != SERVICE {
                    return Err(err("service must be wifi"));
                }
            }
            "user" => {
                user_count += 1;
                if user_count > 1 {
                    return Err(err("duplicate user"));
                }
                if a.val != USER {
                    return Err(err("user must be wifi"));
                }
            }
            "essid" => {
                essid_count += 1;
                if essid_count > 1 {
                    return Err(err("duplicate essid"));
                }
                if a.val.is_empty() {
                    return Err(err("empty essid"));
                }
                if has_control(&a.val) {
                    return Err(err("control character in essid"));
                }
                essid = Some(a.val.as_str());
            }
            _ => return Err(err("unknown public attribute")),
        }
    }

    let Some(essid) = essid else {
        return Err(err("missing essid"));
    };
    let Some(password) = password else {
        return Err(err("missing !password"));
    };
    if proto_count != 1 {
        return Err(err("missing proto"));
    }
    if service_count != 1 {
        return Err(err("missing service"));
    }
    if user_count != 1 {
        return Err(err("missing user"));
    }

    let mut public = AttrList::new();
    public.push(AttrKind::Nameval, "proto", "pass");
    public.push(AttrKind::Nameval, "service", SERVICE);
    public.push(AttrKind::Nameval, "essid", essid);
    public.push(AttrKind::Nameval, "user", USER);
    let mut private = AttrList::new();
    private.push(AttrKind::Nameval, "!password", password);
    Ok((public, private))
}

/// The full `key ... !password=...` line for a sealed vault.
pub fn key_line(key: &Key) -> String {
    let mut line = format!("key {}", key.attr.fmt_attrs());
    if !key.privattr.is_empty() {
        line.push(' ');
        line.push_str(&key.privattr.fmt_attrs());
    }
    line.push('\n');
    line
}

/// Number of Wi-Fi keys currently in the ring.
pub fn wifi_key_count(ring: &crate::keyring::KeyRing) -> usize {
    ring.keys().iter().filter(|k| is_wifi_key(k)).count()
}

/// Handle a validated Wi-Fi `key` ctl line: replace same-pubkey key, then
/// re-seal an unlocked vault.  On rewrite failure the ring is restored.
pub fn ctl_add<E: Env>(ctx: &mut CoreCtx<'_, E>, attr: &AttrList) -> Result<(), String> {
    let (public, private) = validate_attrs(attr)?;
    let backup = if ctx.vault.is_some() { Some(ctx.ring.clone()) } else { None };
    ctx.ring.replace_key(ProtoKind::Pass, public, private, None, false);
    if ctx.vault.is_some()
        && let Err(e) = crate::vault::rewrite_unlocked(ctx)
    {
        if let Some(backup) = backup {
            *ctx.ring = backup;
        }
        return Err(e);
    }
    Ok(())
}
