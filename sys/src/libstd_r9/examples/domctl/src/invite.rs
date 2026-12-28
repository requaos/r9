//! Canonical `R9QR\0` / `r9enroll://` invitation rendering. No signing, ticket
//! registration or provisioning.

use std::fs::File;
use std::io::{Read, Write};

use crypto::identity::{MAX_CREDENTIAL_LEN, ParsedCredential, Subject};
use r9_enroll::{Snapshot, check_dial};
use r9term_proto::enrollment::{EnrollmentQr, ParsedBundle, encode_bundle};
use zeroize::Zeroizing;

use crate::{qr_iso18004::QrMatrix, render_utf8};

/// Display metadata for the UTF-8 and `/dev/draw` QR presenters.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InviteSummary {
    /// The scannable canonical URI.
    pub qr_uri: String,
    /// The target auth domain.
    pub domain: String,
    /// The human label for the invitee, when known.
    pub label_user: String,
    /// The six-digit BLAKE3 short authentication string, 0..1_000_000.
    pub sas_digits: u32,
    /// Ticket TTL in seconds for online invitations.
    pub ttl_secs: Option<u32>,
    /// Local ticket path, when one was staged.
    pub ticket_path: Option<String>,
}

fn err(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}

fn credential(path: &str) -> Result<ParsedCredential, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(err)?
        .take(MAX_CREDENTIAL_LEN as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    ParsedCredential::from_bytes(&bytes).map_err(err)
}

fn snapshot(record: &str, crl: &str) -> Result<Snapshot, String> {
    Snapshot::read(File::open(record).map_err(err)?, File::open(crl).map_err(err)?).map_err(err)
}

fn offline(
    state: &Snapshot,
    user: &ParsedCredential,
    gateway: &ParsedCredential,
    dial: &str,
) -> Result<(EnrollmentQr, Vec<u8>), String> {
    check_dial(dial).map_err(err)?;
    let trust = state.trust(&user.leaf().fields.static_x25519_pub).map_err(err)?;
    let epoch = trust.crl.fresh(trust.now_unix).map_err(err)?.fields().current_epoch;
    let bytes = encode_bundle(trust.pin, epoch, 0, user, gateway, None).map_err(err)?;
    let bundle = ParsedBundle::from_bytes(&bytes).map_err(err)?;
    let qr = EnrollmentQr::offline(*trust.pin, state.domain(), dial, &bundle).map_err(err)?;
    bundle.verify_offline(&qr, &trust).map_err(err)?;
    Ok((qr, bytes))
}

fn ticket(
    state: &Snapshot,
    gateway: &ParsedCredential,
    dial: &str,
    endpoint: &str,
    mut input: impl Read,
) -> Result<EnrollmentQr, String> {
    check_dial(dial).map_err(err)?;
    check_dial(endpoint).map_err(err)?;
    let mut token = Zeroizing::new([0; 32]);
    input.read_exact(token.as_mut()).map_err(err)?;
    if input.read(&mut [0]).map_err(err)? != 0 || *token == [0; 32] {
        return Err("expected one nonzero 32-byte invitation token on stdin".into());
    }
    let fields = &gateway.leaf().fields;
    if fields.subject != Subject::Node {
        return Err("expected node-only gateway".into());
    }
    let trust = state.trust(&fields.static_x25519_pub).map_err(err)?;
    let crl = trust.crl.fresh(trust.now_unix).map_err(err)?;
    let epoch = crypto::crl::current_epoch(crl.fields().current_epoch, trust.epoch_floor);
    gateway.verify(trust.pin, &fields.static_x25519_pub, epoch, &crl).map_err(err)?;
    EnrollmentQr::online(
        *trust.pin,
        state.domain(),
        dial,
        fields.static_x25519_pub,
        *token,
        endpoint,
    )
    .map_err(err)
}

pub fn run(
    args: &[String],
    input: impl Read,
    out: &mut impl Write,
    status: &mut impl Write,
) -> Result<(), String> {
    let (qr, file, uri_only) = match args {
        [mode, record, crl, user, gateway, dial, path, options @ ..] if mode == "offline" => {
            let uri_only = match options {
                [] => false,
                [option] if option == "--uri-only" => true,
                _ => return Err("expected only --uri-only after output path".into()),
            };
            let (qr, bytes) =
                offline(&snapshot(record, crl)?, &credential(user)?, &credential(gateway)?, dial)?;
            (qr, Some((path, bytes)), uri_only)
        }
        [mode, record, crl, gateway, dial, endpoint] if mode == "ticket" => {
            let qr = ticket(&snapshot(record, crl)?, &credential(gateway)?, dial, endpoint, input)?;
            (qr, None, false)
        }
        _ => {
            return Err(
                "expected offline TRUST CRL USER_CRED GATEWAY_CRED DIAL OUT [--uri-only] or ticket TRUST CRL GATEWAY_CRED DIAL ENDPOINT"
                    .into(),
            )
        }
    };
    let uri = qr.to_uri();
    let matrix = QrMatrix::encode_bytes_ecc_m(uri.as_bytes())?;
    if let Some((path, bytes)) = file {
        let mut output = File::create_new(path).map_err(err)?;
        output.write_all(&bytes).and_then(|()| output.sync_all()).map_err(err)?;
    }
    writeln!(status, "domain={} sas={:06}", qr.domain(), qr.sas_digits()).map_err(err)?;
    if uri_only {
        writeln!(out, "{}", uri.as_str()).map_err(err)
    } else {
        render_utf8::write_matrix(out, &matrix, false).map_err(err)
    }
}
