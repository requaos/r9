//! In-memory keyring (`Key`, `KeyRing`, `replacekey`, `findkey`, `disablekey`)
//! matching `factotum/dat.h` and `factotum/util.c`.

use r9_cmdlib::quote;

use crate::attr::{Attr, AttrKind, AttrList, is_ignored_attr, match_attr};
use crate::des::DES_KEY_LEN;
use crate::proto::ProtoKind;

/// Stable key identifier inside a [`KeyRing`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyId(pub u64);

/// One stored key (`struct Key`, `factotum/dat.h:77-86`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub id: KeyId,
    pub proto: ProtoKind,
    pub attr: AttrList,
    pub privattr: AttrList,
    /// Parsed 7-byte DES key for `p9sk1` (`k->priv`).
    pub des_key: Option<[u8; DES_KEY_LEN]>,
    pub successes: u64,
}

pub(crate) fn zeroize_bytes(buf: &mut [u8]) {
    buf.fill(0);
    core::hint::black_box(&*buf);
}

pub(crate) fn zeroize_string(s: &mut String) {
    let zeros = "\0".repeat(s.len());
    s.replace_range(.., &zeros);
    core::hint::black_box(s.as_bytes());
    s.clear();
}

impl Drop for Key {
    fn drop(&mut self) {
        for attr in &mut self.privattr.0 {
            zeroize_string(&mut attr.val);
        }
        if let Some(ref mut des_key) = self.des_key {
            zeroize_bytes(des_key);
        }
    }
}

impl Key {
    /// Format one `/mnt/factotum/ctl` read line (`fs.c:473`):
    /// `"key %A %N\n"` — private attributes appear as `name?` only, never their values.
    pub fn format_ctl_line(&self) -> String {
        format!("key {} {}\n", self.attr.fmt_attrs(), self.privattr.fmt_names())
    }
}

/// Search parameters for [`KeyRing::find_key`] (`struct Keyinfo`, `dat.h:88-96`).
pub struct KeyQuery<'a> {
    pub sysuser: Option<&'a str>,
    pub attr0: &'a AttrList,
    pub attr1: &'a AttrList,
    pub noconf: bool,
    pub skip: usize,
    pub usedisabled: bool,
}

/// Outcome of [`KeyRing::find_key`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindKeyResult {
    Found(Key),
    /// Key matched but carries a `confirm` attribute.
    Confirm,
    /// No key matched and `askforkeys` + `who == None` + query present.
    NeedKey {
        keyinfo: String,
        err: String,
    },
    /// No key matched (or unknown protocol in query).
    Failure(String),
}

/// `factotum`'s key ring (`struct Keyring`, `dat.h:98-102`).
#[derive(Clone, Debug, Default)]
pub struct KeyRing {
    keys: Vec<Key>,
    next_id: u64,
    /// The last verified signed CRL per mesh domain.
    pub(crate) crl_views: crate::crlview::CrlViews,
}

impl KeyRing {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn keys(&self) -> &[Key] {
        &self.keys
    }

    fn holds_dom(&self, dom: &str, of: impl Fn(ProtoKind) -> bool) -> bool {
        self.keys.iter().any(|k| of(k.proto) && k.attr.find_val("dom") == Some(dom))
    }

    /// `dom` names a mesh domain: some `mesh_ca`/`mesh_id`/`mesh_peer`/`mesh_crl` key carries it.
    pub fn is_mesh_dom(&self, dom: &str) -> bool {
        self.holds_dom(dom, ProtoKind::is_mesh_key)
    }

    /// `dom` names a legacy ticket domain: some `p9sk1` key carries it.
    pub fn is_ticket_dom(&self, dom: &str) -> bool {
        self.holds_dom(dom, |p| p == ProtoKind::P9Sk1)
    }

    /// `replacekey` (`util.c:786-810`): if an existing key's public attributes
    /// mutually `match_attr` with the new key's public attributes, replace it
    /// in place; otherwise append (or prepend when `before` is true).
    pub fn replace_key(
        &mut self,
        proto: ProtoKind,
        attr: AttrList,
        privattr: AttrList,
        des_key: Option<[u8; DES_KEY_LEN]>,
        before: bool,
    ) -> KeyId {
        self.next_id += 1;
        let id = KeyId(self.next_id);
        let kn = Key { id, proto, attr, privattr, des_key, successes: 0 };
        for slot in &mut self.keys {
            if match_attr(&kn.attr, &slot.attr, None) && match_attr(&slot.attr, &kn.attr, None) {
                *slot = kn;
                return id;
            }
        }
        if before {
            self.keys.insert(0, kn);
        } else {
            self.keys.push(kn);
        }
        id
    }

    /// Delete every key matching `pat` against its public and private
    /// attributes (`ctlwrite` `Vdelkey`, `rpc.c:432-440`).
    pub fn del_keys(&mut self, pat: &AttrList) -> usize {
        let before = self.keys.len();
        self.keys.retain(|k| !match_attr(pat, &k.attr, Some(&k.privattr)));
        before - self.keys.len()
    }

    /// Set (or add) the public attribute `name=val` on key `id`.
    pub fn set_attr(&mut self, id: KeyId, name: &str, val: &str) {
        let Some(k) = self.keys.iter_mut().find(|k| k.id == id) else {
            return;
        };
        match k.attr.0.iter_mut().find(|a| a.kind == AttrKind::Nameval && a.name == name) {
            Some(a) => a.val = val.to_string(),
            None => k.attr.push(AttrKind::Nameval, name, val),
        }
    }

    /// Record a successful use of `id` (`s->key->successes++`).
    pub fn record_success(&mut self, id: KeyId) {
        if let Some(k) = self.keys.iter_mut().find(|k| k.id == id) {
            k.successes = k.successes.saturating_add(1);
        }
    }

    /// `disablekey` (`util.c:987-1003`): mark a failing key with
    /// `disabled=by.factotum` unless `sflag` (server mode) is set or it is
    /// already disabled.
    pub fn disable_key(&mut self, id: KeyId, sflag: bool) {
        if sflag {
            return;
        }
        let Some(k) = self.keys.iter_mut().find(|k| k.id == id) else {
            return;
        };
        if k.attr.0.iter().any(|a| a.kind == AttrKind::Nameval && a.name == "disabled") {
            return;
        }
        k.attr.push(AttrKind::Nameval, "disabled", "by.factotum");
    }

    /// `findkey` (`util.c:326-429`): search the ring with ownership checks,
    /// disabled-key filtering, `skip`, `confirm` checks, and `needkey` prompt
    /// synthesis.
    pub fn find_key(&self, owner: &str, askforkeys: bool, q: &KeyQuery<'_>) -> FindKeyResult {
        let who = match q.sysuser {
            Some(u) if u == owner => None,
            other => other,
        };
        let (attr2, attr3) = match who {
            Some(u) => {
                let a2 = AttrList::parse(&format!("owner={}", quote(u)));
                let a3 = AttrList::parse("owner=*");
                (Some(a2), Some(a3))
            }
            None => (None, None),
        };

        if let Some(p) = q.attr0.find_val("proto").or_else(|| q.attr1.find_val("proto"))
            && ProtoKind::from_name(p).is_none()
        {
            return FindKeyResult::Failure(format!("unknown protocol {p}"));
        }

        let mut nmatch = 0usize;
        for k in &self.keys {
            if k.attr.find_val("disabled").is_some() && !q.usedisabled {
                continue;
            }
            if match_attr(q.attr0, &k.attr, Some(&k.privattr))
                && match_attr(q.attr1, &k.attr, Some(&k.privattr))
            {
                if let (Some(a2), Some(a3)) = (&attr2, &attr3)
                    && !match_attr(a2, &k.attr, None)
                    && !match_attr(a3, &k.attr, None)
                {
                    continue;
                }
                if nmatch < q.skip {
                    nmatch += 1;
                    continue;
                }
                if !q.noconf && k.attr.find_val("confirm").is_some() {
                    return FindKeyResult::Confirm;
                }
                return FindKeyResult::Found(k.clone());
            }
        }

        let err = format!("no key matches {} {}", q.attr0.fmt_attrs(), q.attr1.fmt_attrs());
        if askforkeys && who.is_none() && (q.attr0.has_queries() || q.attr1.has_queries()) {
            let keyinfo = if nmatch == 0 {
                let mut combined = AttrList(
                    q.attr0
                        .0
                        .iter()
                        .chain(q.attr1.0.iter())
                        .filter(|a| !is_ignored_attr(&a.name))
                        .cloned()
                        .collect::<Vec<Attr>>(),
                );
                combined.sort();
                combined.fmt_attrs()
            } else {
                String::new()
            };
            return FindKeyResult::NeedKey { keyinfo, err };
        }
        FindKeyResult::Failure(err)
    }
}
