//! Run under the independent witness account. Only public inputs leave the signing process.
#![forbid(unsafe_code)]

use crypto::cert::{DalekEd25519, Ed25519Signer};
use crypto::identity::{AuthorityKey, Domain, GROUP_LIMITS, MAX_CRL_LEN, RootPin, directory};
use crypto::noise_ik::v2::Secret;
use r9_identity_store::{
    Pair, PolicyLimits, Publication, RECEIPT_LEN, Store, Witness, verify_receipt,
};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 16 << 20, referenced_bytes: 64 << 20, sets: GROUP_LIMITS };
const USAGE: &str =
    "r9-witness init|advance PIN_RECORD CACHE WITNESS PUBLICATION SOURCE_UNIX [PREVIOUS_RECEIPT]";

fn read(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(max as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| "public input unavailable")?;
    if bytes.is_empty() || bytes.len() > max {
        return Err("invalid input size".into());
    }
    Ok(bytes)
}

fn pin(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 || !text.is_ascii() {
        return Err("invalid public key".into());
    }
    let mut bytes = [0; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| "invalid public key")?;
    }
    if bytes == [0; 32] {
        return Err("empty public key".into());
    }
    Ok(bytes)
}

fn issue(args: &[String]) -> Result<Vec<u8>, String> {
    let [mode, record, cache, witness, publication, unix, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    if !matches!((mode.as_str(), rest.len()), ("init", 0) | ("advance", 1)) {
        return Err(USAGE.into());
    }
    let config = read(Path::new(record), 512)?;
    let words = std::str::from_utf8(&config)
        .map_err(|_| "invalid pin record")?
        .split_whitespace()
        .collect::<Vec<_>>();
    let [domain, issuer, kid, root, witness_key] = words.as_slice() else {
        return Err("expected domain issuer-id kid root-public witness-public".into());
    };
    let root = RootPin {
        domain: Domain::from_name(domain),
        key: AuthorityKey {
            issuer_id: issuer.parse().map_err(|_| "invalid issuer id")?,
            kid: kid.parse().map_err(|_| "invalid kid")?,
            ed25519_pub: pin(root)?,
        },
    };
    let public = pin(witness_key)?;
    let mut seed = Secret::new([0; 32]);
    use std::os::fd::AsFd;
    let mut input = File::from(
        std::io::stdin().as_fd().try_clone_to_owned().map_err(|_| "no protected input")?,
    );
    input.read_exact(&mut *seed).map_err(|_| "signing provider unavailable")?;
    if input.read(&mut [0]).map_err(|_| "signing provider failed")? != 0
        || *seed == [0; 32]
        || public == root.key.ed25519_pub
        || DalekEd25519.pubkey_from_seed(&seed) != public
    {
        return Err("signer mismatch".into());
    }
    let witness = Path::new(witness);
    let base = Path::new(publication);
    let list = Publication {
        crl: &read(&base.join("current.crl"), MAX_CRL_LEN)?,
        published_unix: unix.parse().map_err(|_| "invalid trusted publication time")?,
    };
    let pair = Pair {
        signature: &read(&base.join("users.sig"), directory::HEADER_LEN)?,
        users: &read(&base.join("users"), directory::MAX_BODY)?,
        policy: &read(&base.join("policy"), LIMITS.image_bytes)?,
    };
    let now =
        SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| "clock unavailable")?.as_secs();
    let denied = |e| format!("publication refused: {e:?}");
    if mode == "init" {
        let store = Store::create(cache, root, LIMITS, list, now).map_err(denied)?;
        store.publish_pair(pair, now).map_err(denied)?;
        let signer = Witness::create(witness, &store, &seed).map_err(denied)?;
        Ok(signer.receipt().map_err(denied)?.to_vec())
    } else {
        let prior = read(Path::new(&rest[0]), RECEIPT_LEN)?;
        let expected = verify_receipt(&prior, &public).map_err(denied)?;
        let mut signer = Witness::open(witness, public, expected).map_err(denied)?;
        let actual = verify_receipt(signer.receipt().map_err(denied)?, &public).map_err(denied)?;
        let store = Store::open(cache, &[root], LIMITS, actual).map_err(denied)?;
        if actual != expected {
            return Err("witness advanced: reconcile the previous receipt first".into());
        }
        store.publish_crl(list, now).map_err(denied)?;
        store.publish_pair(pair, now).map_err(denied)?;
        Ok(signer.acknowledge(expected, &store, &seed).map_err(denied)?.to_vec())
    }
}

fn main() -> Result<(), String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let bytes = match args.as_slice() {
        [mode, key, dir, previous] if mode == "export" => {
            let public = pin(key)?;
            let floor = verify_receipt(&read(Path::new(previous), RECEIPT_LEN)?, &public)
                .map_err(|_| "invalid floor")?;
            let signer =
                Witness::open(Path::new(dir), public, floor).map_err(|_| "witness unavailable")?;
            signer.receipt().map_err(|_| "bad witness record")?.to_vec()
        }
        _ => issue(&args)?,
    };
    std::io::stdout().write_all(&bytes).map_err(|_| "receipt delivery failed".into())
}
