use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
    Domain, GROUP_LIMITS, IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid,
    VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::{blake3_hash, node_id_from_pubkey};
use ds::idset64::IdSet64;
use r9_identity_store::{
    Authorized, Pair, PolicyLimits, Publication, Store, Witness, verify_receipt,
};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    PermMask, PolicyTables, PrincipalRecord, ProviderRecord, QuotaPolicy, ScopeMode, ScopeRecord,
    ScopeRuleEntry, SigningParams, encode_signed_policy,
};

use super::{hex, random32, write_file, write_private};

const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 16 << 20, referenced_bytes: 64 << 20, sets: GROUP_LIMITS };

struct Client {
    role: String,
    credential: Vec<u8>,
    secret: [u8; 32],
    service: String,
    gateway: Option<String>,
}

struct Input {
    domain: String,
    pin: RootPin,
    ca_seed: [u8; 32],
    psk: [u8; 32],
    node_credential: Vec<u8>,
    node_secret: [u8; 32],
    witness_seed: [u8; 32],
    users: Vec<u8>,
    users_sig: Vec<u8>,
    crl: Vec<u8>,
    revoked_update: Option<Vec<u8>>,
    revoke_at_start: bool,
    epoch: u16,
    export_user: String,
    export_uid: u64,
    server_service: String,
    clients: Vec<Client>,
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn text(path: &Path) -> Result<String, String> {
    read(path)
        .and_then(|b| String::from_utf8(b).map_err(|_| format!("{}: not UTF-8", path.display())))
}

fn hex32(path: &Path) -> Result<[u8; 32], String> {
    let raw = text(path)?;
    let raw = raw.trim();
    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{}: expected 64 hexadecimal digits", path.display()));
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&raw[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("{}: bad hex", path.display()))?;
    }
    if out == [0; 32] {
        return Err(format!("{}: zero key", path.display()));
    }
    Ok(out)
}

fn field<'a>(body: &'a str, name: &str) -> Result<&'a str, String> {
    body.lines()
        .find_map(|line| line.trim().split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v))
        .ok_or_else(|| format!("missing {name}"))
}

fn role_name(role: &str) -> Result<(), String> {
    if (1..=32).contains(&role.len())
        && role.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Ok(())
    } else {
        Err(format!("invalid driver role {role:?}"))
    }
}

fn service(name: &str) -> Result<String, String> {
    if matches!(name, "cpu" | "import") {
        Ok(name.to_string())
    } else {
        Err(format!("unsupported driver service {name:?}"))
    }
}

fn mesh_client(root: &Path, role: &str) -> Result<Client, String> {
    role_name(role)?;
    let dir = root.join(role);
    let credential = read(&dir.join("user.cred"))?;
    let secret = hex32(&dir.join("x25519"))?;
    let service_name = match dir.join("service").exists() {
        true => text(&dir.join("service"))?,
        false => "cpu".to_string(),
    };
    Ok(Client {
        role: role.to_string(),
        credential,
        secret,
        service: service(service_name.trim())?,
        gateway: match dir.join("gateway").exists() {
            true => Some(text(&dir.join("gateway"))?.trim().to_string()),
            false => None,
        },
    })
}

fn revoke_next_crl(
    pin: &RootPin,
    ca_seed: &[u8; 32],
    initial_crl: &[u8],
    credential: &ParsedCredential,
) -> Result<Vec<u8>, String> {
    let reference = credential.leaf().fields.reference;
    let serials = IdSet64::from_sorted_unique(&[reference.serial.get()])
        .map_err(|e| format!("revoked serial: {e:?}"))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock unavailable".to_string())?
        .as_secs();
    let current =
        VerifiedCrl::verify(initial_crl, pin, now).map_err(|e| format!("initial CRL: {e:?}"))?;
    let fields = current.fields();
    CrlFields {
        seq: fields.seq.checked_add(1).ok_or_else(|| "CRL sequence exhausted".to_string())?,
        min_valid_epoch: fields.min_valid_epoch,
        current_epoch: fields.current_epoch,
    }
    .sign(pin, &IdSet64::new(), &[(reference.issuer_id, &serials)], ca_seed)
    .map_err(|e| format!("revoked CRL: {e:?}"))
}

fn revoke_client_at_start(
    input: &Path,
    pin: &RootPin,
    ca_seed: &[u8; 32],
    initial_crl: &[u8],
    clients: &[Client],
) -> Result<Option<Vec<u8>>, String> {
    let marker = input.join("driver-revoke");
    if !marker.is_file() {
        return Ok(None);
    }
    let role = text(&marker)?;
    let client = clients
        .iter()
        .find(|client| client.role == role.trim())
        .ok_or_else(|| format!("unknown revoked client {role:?}"))?;
    let credential = ParsedCredential::from_bytes(&client.credential)
        .map_err(|e| format!("revoked credential: {e:?}"))?;
    revoke_next_crl(pin, ca_seed, initial_crl, &credential).map(Some)
}

fn meshsetup_input(input: &Path) -> Result<Input, String> {
    let state = text(&input.join("state"))?;
    let domain = field(&state, "domain")?.to_string();
    let issuer: IssuerId =
        field(&state, "issuer")?.parse().map_err(|_| "bad issuer".to_string())?;
    let kid = KeyId::new(field(&state, "kid")?.parse().map_err(|_| "bad kid")?)
        .map_err(|_| "zero kid")?;
    let epoch = field(&state, "epoch")?.parse().map_err(|_| "bad epoch")?;
    if epoch == 0 {
        return Err("zero epoch".to_string());
    }
    let ca_pub = hex32(&input.join("ca.pub"))?;
    let server_node = field(&state, "server_node")?;
    let clients_dir = input.join("driver-clients");
    let mut roles = fs::read_dir(&clients_dir)
        .map_err(|e| format!("{}: {e}", clients_dir.display()))?
        .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{}: {e}", clients_dir.display()))?;
    roles.sort();
    if roles.is_empty() {
        return Err("no protected client profiles requested".to_string());
    }
    let clients =
        roles.iter().map(|role| mesh_client(&clients_dir, role)).collect::<Result<Vec<_>, _>>()?;
    let pin = RootPin {
        domain: Domain::from_name(&domain),
        key: AuthorityKey { issuer_id: issuer, kid, ed25519_pub: ca_pub },
    };
    let ca_seed = hex32(&input.join("ca.key"))?;
    let crl = read(&input.join("revoked.roar"))?;
    let node_credential = read(&input.join("peers").join(format!("{server_node}.cred")))?;
    let discovery_crl = input.join("driver-discovery-crl").is_file();
    let revoked_update = if discovery_crl {
        let credential = ParsedCredential::from_bytes(&node_credential)
            .map_err(|e| format!("discovery server credential: {e:?}"))?;
        Some(revoke_next_crl(&pin, &ca_seed, &crl, &credential)?)
    } else {
        revoke_client_at_start(input, &pin, &ca_seed, &crl, &clients)?
    };
    Ok(Input {
        pin,
        domain,
        ca_seed,
        psk: hex32(&input.join("dom.psk"))?,
        node_credential,
        node_secret: hex32(&input.join("server.x25519"))?,
        witness_seed: hex32(&input.join("server.ed25519"))?,
        users: read(&input.join("users"))?,
        users_sig: read(&input.join("users.sig"))?,
        crl,
        revoke_at_start: !discovery_crl && revoked_update.is_some(),
        revoked_update,
        epoch,
        export_user: field(&state, "user")?.to_string(),
        export_uid: field(&state, "uid")?.parse().map_err(|_| "bad export uid")?,
        server_service: "cpu".to_string(),
        clients,
    })
}

fn discovery_input(input: &Path) -> Result<Input, String> {
    let ca_line = text(&input.join("ca.line"))?;
    let words = ca_line.split_whitespace().collect::<Vec<_>>();
    let value = |name: &str| {
        words
            .iter()
            .find_map(|word| word.strip_prefix(&format!("{name}=")))
            .ok_or_else(|| format!("ca.line missing {name}"))
    };
    let domain = value("dom")?.to_string();
    let issuer: IssuerId = value("issuer")?.parse().map_err(|_| "bad issuer".to_string())?;
    let kid = KeyId::new(value("kid")?.parse().map_err(|_| "bad kid")?).map_err(|_| "zero kid")?;
    let epoch = value("epoch")?.parse().map_err(|_| "bad epoch")?;
    let ca_seed = hex32(&input.join("ca.key"))?;
    let ca_pub = hex32(&input.join("ca.pub"))?;
    let pin = RootPin {
        domain: Domain::from_name(&domain),
        key: AuthorityKey { issuer_id: issuer, kid, ed25519_pub: ca_pub },
    };
    let users = b"2000:glenda::\ng4:import::glenda\n".to_vec();
    let users_sig = directory::sign(&pin, 1, &users, &ca_seed)
        .map_err(|e| format!("users signature: {e:?}"))?
        .to_vec();
    Ok(Input {
        domain,
        pin,
        ca_seed,
        psk: hex32(&input.join("dom.psk"))?,
        node_credential: read(&input.join("a.cred"))?,
        node_secret: hex32(&input.join("a.x25519"))?,
        witness_seed: hex32(&input.join("a.ed25519"))?,
        users,
        users_sig,
        crl: read(&input.join("revoked.roar"))?,
        revoked_update: Some(read(&input.join("revoked-revoked.roar"))?),
        revoke_at_start: false,
        epoch,
        export_user: "glenda".to_string(),
        export_uid: 2000,
        server_service: "import".to_string(),
        clients: vec![Client {
            role: "b".to_string(),
            credential: read(&input.join("b.cred"))?,
            secret: hex32(&input.join("b.x25519"))?,
            service: "import".to_string(),
            gateway: None,
        }],
    })
}

fn load_input(input: &Path) -> Result<Input, String> {
    if input.join("state").is_file() {
        meshsetup_input(input)
    } else if input.join("ca.line").is_file() {
        discovery_input(input)
    } else {
        Err(format!("{} is not a supported mesh driver fixture input", input.display()))
    }
}

fn allow_policy(input: &Input) -> Result<Vec<u8>, String> {
    let directory = VerifiedDirectory::verify(&input.users_sig, &input.users, &input.pin, 0)
        .map_err(|e| format!("users directory: {e:?}"))?;
    let body = std::str::from_utf8(&input.users).map_err(|_| "users is not UTF-8".to_string())?;
    let mut principals = Vec::new();
    let mut groups = Vec::new();
    for line in body.lines() {
        let fields = line.split(':').collect::<Vec<_>>();
        if fields.len() != 4 {
            return Err("malformed users row".to_string());
        }
        if let Some(gid) = fields[0].strip_prefix('g') {
            groups.push(gid.parse::<u64>().map_err(|_| "bad gid")?);
        } else {
            let uid =
                Uid::new(fields[0].parse().map_err(|_| "bad uid")?).map_err(|_| "reserved uid")?;
            principals.push(uid);
        }
    }
    groups.sort_unstable();
    groups.dedup();
    let group_set = IdSet64::from_sorted_unique(&groups).map_err(|e| format!("groups: {e:?}"))?;
    let principals = principals
        .into_iter()
        .map(|uid| PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid,
            mapped_uid: uid,
            projected_groups: group_set.clone(),
            active_roles: vec![1],
            overrides: Vec::new(),
        })
        .collect();
    let tables = PolicyTables {
        domain_hash: input.pin.domain.0,
        anon_perm_ceiling: PermMask::EMPTY,
        anon_role: None,
        providers: vec![ProviderRecord {
            provider_slot: 0,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: input.pin.domain.0,
            group_ceiling: group_set.clone(),
            allowed_perm_ceiling: PermMask::ALL_V1,
            default_roles: vec![1],
            max_crl_staleness_sec: 0,
        }],
        claims: Vec::new(),
        scopes: vec![ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: "/".to_string(),
            path_hash64: scope_path_hash64(&input.pin.domain.0, "/"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        }],
        scope_role_rules: vec![ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow: PermMask::ALL_V1,
            guard_deny: PermMask::EMPTY,
        }],
        principals,
        projections: Vec::new(),
        quota: QuotaPolicy::default(),
    };
    let params = SigningParams {
        issuer_kid: input.pin.key.kid.get(),
        flags: 0,
        policy_seq: 1,
        issued_epoch: input.epoch,
        min_valid_epoch: 1,
    };
    encode_signed_policy(&DalekEd25519, &input.ca_seed, &tables, &directory, &params)
        .map_err(|e| format!("driver policy: {e:?}"))
}

fn snapshot(
    input: &Input,
    policy: &[u8],
    dir: &Path,
    user: Option<&[u8]>,
    node_credential: &[u8],
    crl: &[u8],
) -> Result<(), String> {
    for (name, bytes) in [
        ("users", input.users.as_slice()),
        ("users.sig", input.users_sig.as_slice()),
        ("policy", policy),
        ("current.crl", crl),
        ("node.cred", node_credential),
    ] {
        write_file(&dir.join(name), bytes)?;
    }
    if let Some(credential) = user {
        write_file(&dir.join("user.cred"), credential)?;
    }
    Ok(())
}

fn keyblob(secret: &[u8; 32], psk: &[u8; 32]) -> [u8; 64] {
    let mut blob = [0u8; 64];
    blob[..32].copy_from_slice(secret);
    blob[32..].copy_from_slice(psk);
    blob
}

fn profile(
    input: &Input,
    role: &str,
    kind: &str,
    service: &str,
    digest: &str,
    receipt: &str,
) -> String {
    format!(
        "mesh {kind} {service} {} 1 /mesh/publication/{role} /mesh/{receipt} /mesh/witness.pub /mesh/{digest}\n",
        input.domain
    )
}

fn intermediate_node(input: &Input, client: &Client) -> Result<Vec<u8>, String> {
    let user = ParsedCredential::from_bytes(&client.credential)
        .map_err(|e| format!("{} credential: {e:?}", client.role))?;
    let leaf = &user.leaf().fields;
    let serial = leaf
        .reference
        .serial
        .get()
        .checked_add(1_000_000)
        .ok_or_else(|| "intermediate serial exhausted".to_string())?;
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: input.pin.domain,
            issuer_id: input.pin.key.issuer_id,
            serial: Serial::new(serial).map_err(|_| "zero intermediate serial")?,
        },
        issuer_kid: input.pin.key.kid,
        valid_from: leaf.valid_from,
        expires: leaf.expires,
        static_x25519_pub: leaf.static_x25519_pub,
        beacon_signing_pub: leaf.beacon_signing_pub,
        subject: Subject::Node,
    };
    let credential = BundledCertificate::sign(fields, &IdSet64::new(), &input.ca_seed)
        .map_err(|e| format!("intermediate node: {e:?}"))?;
    ParsedCredential::new(credential, None)
        .map_err(|e| format!("intermediate node: {e:?}"))?
        .to_bytes()
        .map_err(|e| format!("intermediate node: {e:?}"))
}

fn validate_input(input: &Input, now: u64) -> Result<(), String> {
    if DalekEd25519.pubkey_from_seed(&input.ca_seed) != input.pin.key.ed25519_pub {
        return Err("authority key mismatch".to_string());
    }
    let crl =
        VerifiedCrl::verify(&input.crl, &input.pin, now).map_err(|e| format!("CRL: {e:?}"))?;
    let current = CrlState::restore(crl);
    let fresh = current.fresh(now).map_err(|e| format!("stale CRL: {e:?}"))?;
    let node = ParsedCredential::from_bytes(&input.node_credential)
        .map_err(|e| format!("node credential: {e:?}"))?;
    if node.leaf().fields.subject != Subject::Node {
        return Err("server credential is not a node".to_string());
    }
    node.verify(
        &input.pin,
        &X25519.pubkey_from_secret(&input.node_secret),
        fresh.fields().current_epoch,
        &fresh,
    )
    .map_err(|e| format!("server credential: {e:?}"))?;
    if node.leaf().fields.beacon_signing_pub()
        != Some(&DalekEd25519.pubkey_from_seed(&input.witness_seed))
    {
        return Err("witness/server beacon key mismatch".to_string());
    }
    for client in &input.clients {
        let credential = ParsedCredential::from_bytes(&client.credential)
            .map_err(|e| format!("{} credential: {e:?}", client.role))?;
        if !matches!(credential.leaf().fields.subject, Subject::User(_)) {
            return Err(format!("{} is not a user credential", client.role));
        }
        credential
            .verify(
                &input.pin,
                &X25519.pubkey_from_secret(&client.secret),
                fresh.fields().current_epoch,
                &fresh,
            )
            .map_err(|e| format!("{} credential: {e:?}", client.role))?;
    }
    Ok(())
}

pub fn key(out: &Path) -> Result<(), String> {
    if out.exists() {
        return Err(format!("{} already exists", out.display()));
    }
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let x = random32()?;
    let sign = random32()?;
    write_private(&out.join("x25519"), format!("{}\n", hex(&x)).as_bytes())?;
    write_private(&out.join("ed25519"), format!("{}\n", hex(&sign)).as_bytes())?;
    write_file(
        &out.join("x25519.pub"),
        format!("{}\n", hex(&X25519.pubkey_from_secret(&x))).as_bytes(),
    )?;
    write_file(
        &out.join("ed25519.pub"),
        format!("{}\n", hex(&DalekEd25519.pubkey_from_seed(&sign))).as_bytes(),
    )?;
    Ok(())
}

pub fn provision(input_path: &Path, policy_path: &Path, out: &Path) -> Result<(), String> {
    if out.exists() {
        return Err(format!("{} already exists", out.display()));
    }
    let input = load_input(input_path)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock unavailable".to_string())?
        .as_secs();
    validate_input(&input, now)?;
    let policy =
        if policy_path == Path::new("-") { allow_policy(&input)? } else { read(policy_path)? };
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(out, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", out.display()))?;
    }
    let publication = out.join("publication");
    let server_crl = if input.revoke_at_start {
        input.revoked_update.as_deref().ok_or_else(|| "missing revoked CRL".to_string())?
    } else {
        &input.crl
    };
    let client_receipt = if input.revoke_at_start { "receipt-client" } else { "receipt" };
    snapshot(
        &input,
        &policy,
        &publication.join("server"),
        None,
        &input.node_credential,
        server_crl,
    )?;
    write_file(
        &out.join("profiles/server.conf"),
        profile(&input, "server", "server", &input.server_service, "node.digest", "receipt")
            .as_bytes(),
    )?;
    write_private(&out.join("keys/server.keyblob"), &keyblob(&input.node_secret, &input.psk))?;
    let mut meta = format!(
        "server_node={}\ndomain={}\nserver.user={}\nserver.uid={}\n",
        hex(&node_id_from_pubkey(&X25519.pubkey_from_secret(&input.node_secret))),
        input.domain,
        input.export_user,
        input.export_uid
    );
    for client in &input.clients {
        let mut gateway_credential = None;
        let mut digest = "node.digest".to_string();
        if let Some(gateway) = &client.gateway {
            role_name(gateway)?;
            let target = input
                .clients
                .iter()
                .find(|candidate| &candidate.role == gateway)
                .ok_or_else(|| format!("unknown gateway profile {gateway}"))?;
            let server_role = format!("server-{gateway}");
            let credential = intermediate_node(&input, target)?;
            snapshot(
                &input,
                &policy,
                &publication.join(&server_role),
                None,
                &credential,
                server_crl,
            )?;
            digest = format!("{server_role}.digest");
            write_file(&out.join(&digest), &blake3_hash(&credential))?;
            write_file(
                &out.join("profiles").join(format!("{server_role}.conf")),
                profile(&input, &server_role, "server", &target.service, &digest, "receipt")
                    .as_bytes(),
            )?;
            write_private(
                &out.join("keys").join(format!("{server_role}.keyblob")),
                &keyblob(&target.secret, &input.psk),
            )?;
            write_file(
                &out.join("export-chain.rc"),
                format!(
                    "echo export $1 mesh /tmp/chain/factotum/rpc {} {} 1 /mesh/publication/{} /mesh/receipt /mesh/witness.pub 'root=/' >'#m/ctl'\n",
                    input.export_user, input.export_uid, server_role
                )
                .as_bytes(),
            )?;
            gateway_credential = Some(credential);
        }
        snapshot(
            &input,
            &policy,
            &publication.join(&client.role),
            Some(&client.credential),
            gateway_credential.as_deref().unwrap_or(&input.node_credential),
            &input.crl,
        )?;
        write_file(
            &out.join("profiles").join(format!("{}.conf", client.role)),
            profile(&input, &client.role, "client", &client.service, &digest, client_receipt)
                .as_bytes(),
        )?;
        write_private(
            &out.join("keys").join(format!("{}.keyblob", client.role)),
            &keyblob(&client.secret, &input.psk),
        )?;
        let parsed = ParsedCredential::from_bytes(&client.credential)
            .map_err(|e| format!("{} principal: {e:?}", client.role))?;
        if let Subject::User(uid) = parsed.leaf().fields.subject {
            let directory =
                VerifiedDirectory::verify(&input.users_sig, &input.users, &input.pin, 0)
                    .map_err(|e| format!("users directory: {e:?}"))?;
            let user =
                directory.user_name(uid).ok_or_else(|| format!("{} user missing", client.role))?;
            meta.push_str(&format!(
                "{}.user={}\n{}.uid={}\n",
                client.role,
                user,
                client.role,
                uid.get()
            ));
            write_file(
                &out.join(format!("export-{}.rc", client.role)),
                format!(
                    "echo export $1 mesh /mnt/factotum/rpc {} {} 1 /mesh/publication/server /mesh/receipt /mesh/witness.pub 'root=/' $2 >'#m/ctl'\n",
                    user,
                    uid.get()
                )
                .as_bytes(),
            )?;
        }
    }
    write_file(&out.join("meta"), meta.as_bytes())?;
    // The server's seat for a node's own activation ladder (rc-sourceable):
    // the service account the certified server must run as, its uid, the
    // domain, and the factotum profile name the fixture's server.conf holds.
    write_file(
        &out.join("server.rc"),
        format!(
            "suser={}\nsuid={}\nsdom={}\nsprofile=mesh\n",
            input.export_user, input.export_uid, input.domain
        )
        .as_bytes(),
    )?;
    write_file(
        &out.join("root.rc"),
        b"mkdir -p /tmp/export/$1 /tmp/export/lib\nbind /$1 /tmp/export/$1\nbind /lib /tmp/export/lib\necho ROOT-OK\n",
    )?;
    write_file(
        &out.join("probe-once.rc"),
        format!(
            "meshviz --probe-once --live $1 --domain {} --node $2 --profile mesh --service /mnt/export --uname $3 $4 $5 $6 $7\n",
            input.domain
        )
        .as_bytes(),
    )?;
    write_file(
        &out.join("probe-soak.rc"),
        format!(
            "meshviz --probe-soak --live $1 --domain {} --node $2 --profile mesh --service /mnt/export --uname $3 --probes 1000 --probe-delay-ms 10\n",
            input.domain
        )
        .as_bytes(),
    )?;
    write_file(
        &out.join("export.rc"),
        format!(
            "echo export $1 mesh /mnt/factotum/rpc {} {} 1 /mesh/publication/server /mesh/receipt /mesh/witness.pub 'root=/' $2 >'#m/ctl'\n",
            input.export_user, input.export_uid
        )
        .as_bytes(),
    )?;
    let witness_pub = DalekEd25519.pubkey_from_seed(&input.witness_seed);
    write_file(&out.join("witness.pub"), &witness_pub)?;
    let node_digest = blake3_hash(&input.node_credential);
    write_file(&out.join("node.digest"), &node_digest)?;
    // The same two pins as hex lines, for the certified cpusrv whose
    // witness=/node_digest= arguments are 64 hex digits, not raw bytes.
    write_file(&out.join("witness.hex"), format!("{}\n", hex(&witness_pub)).as_bytes())?;
    write_file(&out.join("node_digest.hex"), format!("{}\n", hex(&node_digest)).as_bytes())?;
    if let Some(crl) = &input.revoked_update {
        write_file(&out.join("revoked-update.roar"), crl)?;
    }
    let work = out.join(".work");
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let store = Store::create(
        work.join("cache"),
        input.pin,
        LIMITS,
        Publication { crl: server_crl, published_unix: now },
        now,
    )
    .map_err(|e| format!("publication store: {e:?}"))?;
    store
        .publish_pair(
            Pair { signature: &input.users_sig, users: &input.users, policy: &policy },
            now,
        )
        .map_err(|e| format!("publication pair: {e:?}"))?;
    let witness = Witness::create(&work.join("witness"), &store, &input.witness_seed)
        .map_err(|e| format!("witness: {e:?}"))?;
    let receipt = witness.receipt().map_err(|e| format!("receipt: {e:?}"))?.to_vec();
    let checkpoint =
        verify_receipt(&receipt, &witness_pub).map_err(|e| format!("receipt: {e:?}"))?;
    Authorized::verify(
        std::slice::from_ref(&input.pin),
        LIMITS,
        checkpoint,
        Pair { signature: &input.users_sig, users: &input.users, policy: &policy },
        Publication { crl: server_crl, published_unix: now },
        now,
    )
    .map_err(|e| format!("publication verification: {e:?}"))?;
    write_file(&out.join("receipt"), &receipt)?;
    if input.revoke_at_start {
        let client_work = out.join(".work-client");
        fs::create_dir_all(&client_work).map_err(|e| format!("{}: {e}", client_work.display()))?;
        let client_store = Store::create(
            client_work.join("cache"),
            input.pin,
            LIMITS,
            Publication { crl: &input.crl, published_unix: now },
            now,
        )
        .map_err(|e| format!("client publication store: {e:?}"))?;
        client_store
            .publish_pair(
                Pair { signature: &input.users_sig, users: &input.users, policy: &policy },
                now,
            )
            .map_err(|e| format!("client publication pair: {e:?}"))?;
        let client_witness =
            Witness::create(&client_work.join("witness"), &client_store, &input.witness_seed)
                .map_err(|e| format!("client witness: {e:?}"))?;
        let client_receipt =
            client_witness.receipt().map_err(|e| format!("client receipt: {e:?}"))?.to_vec();
        let client_checkpoint = verify_receipt(&client_receipt, &witness_pub)
            .map_err(|e| format!("client receipt: {e:?}"))?;
        Authorized::verify(
            std::slice::from_ref(&input.pin),
            LIMITS,
            client_checkpoint,
            Pair { signature: &input.users_sig, users: &input.users, policy: &policy },
            Publication { crl: &input.crl, published_unix: now },
            now,
        )
        .map_err(|e| format!("client publication verification: {e:?}"))?;
        write_file(&out.join("receipt-client"), &client_receipt)?;
        fs::remove_dir_all(&client_work).map_err(|e| format!("{}: {e}", client_work.display()))?;
    }
    fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    println!(
        "driver fixtures: domain={} clients={} policy_bytes={}",
        input.domain,
        input.clients.len(),
        policy.len()
    );
    Ok(())
}

pub fn successor(input_path: &Path, policy_path: &Path, out: &Path) -> Result<(), String> {
    let input = load_input(input_path)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock unavailable".to_string())?
        .as_secs();
    validate_input(&input, now)?;
    let initial = read(&out.join("publication/server/policy"))?;
    let initial_receipt = read(&out.join("receipt"))?;
    let successor = read(policy_path)?;
    let work = out.join(".work-successor");
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let store = Store::create(
        work.join("cache"),
        input.pin,
        LIMITS,
        Publication { crl: &input.crl, published_unix: now },
        now,
    )
    .map_err(|e| format!("successor store: {e:?}"))?;
    store
        .publish_pair(
            Pair { signature: &input.users_sig, users: &input.users, policy: &initial },
            now,
        )
        .map_err(|e| format!("initial publication pair: {e:?}"))?;
    store
        .publish_pair(
            Pair { signature: &input.users_sig, users: &input.users, policy: &successor },
            now,
        )
        .map_err(|e| format!("successor publication pair: {e:?}"))?;
    let witness = Witness::create(&work.join("witness"), &store, &input.witness_seed)
        .map_err(|e| format!("successor witness: {e:?}"))?;
    let receipt = witness.receipt().map_err(|e| format!("successor receipt: {e:?}"))?.to_vec();
    let checkpoint = verify_receipt(&receipt, &DalekEd25519.pubkey_from_seed(&input.witness_seed))
        .map_err(|e| format!("successor receipt: {e:?}"))?;
    let initial_checkpoint = verify_receipt(
        &initial_receipt,
        &DalekEd25519.pubkey_from_seed(&input.witness_seed),
    )
    .map_err(|e| format!("initial receipt: {e:?}"))?;
    checkpoint
        .check_successor(initial_checkpoint)
        .map_err(|e| format!("successor checkpoint: {e:?}"))?;
    Authorized::verify(
        std::slice::from_ref(&input.pin),
        LIMITS,
        checkpoint,
        Pair { signature: &input.users_sig, users: &input.users, policy: &successor },
        Publication { crl: &input.crl, published_unix: now },
        now,
    )
    .map_err(|e| format!("successor publication verification: {e:?}"))?;
    write_file(&out.join("policy-next"), &successor)?;
    write_file(&out.join("receipt-next"), &receipt)?;
    fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    Ok(())
}
