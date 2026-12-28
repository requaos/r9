//! `upas` — RFC 5322/MIME mail parsing and the Plan 9 `upas/fs` 9P2000
//! filesystem, in safe Rust over [`r9_9p`].

#![forbid(unsafe_code)]

pub mod mailfs;
pub mod rfc5322;

use std::io::{self, Read, Write};

pub use mailfs::{
    Caller, MailFile, MailFs, MailMessage, MailNode, Mailbox, PrincipalResolver, UpasAux,
    default_principal,
};
pub use rfc5322::{
    Address, ContentType, DateTime, Header, Mbox, MboxMessage, Message, MimeError, decode_base64,
    decode_quoted_printable, encode_base64, parse_addresses, parse_date, split_multipart,
};

/// Serve `/mail/fs` over standard input and output.
pub fn serve_stdio() -> io::Result<()> {
    let mut fs = MailFs::new();
    let mut conn = Stdio;
    r9_9p::serve(&mut conn, &mut fs)
}

/// The standard streams as one duplex connection.
pub struct Stdio;

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().lock().read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().lock().flush()
    }
}
