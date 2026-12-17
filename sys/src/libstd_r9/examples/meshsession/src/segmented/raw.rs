use std::io::{Read, Write};

use crypto::mac::Blake3;

use super::{Body, Exchange, Kind};
use crate::raw::{get_str, put_str, read_exact, send};

const MAGIC: &[u8; 8] = b"r9mesh3\0";

fn receive(io: &mut impl Read, kind: Kind, t: &mut Blake3) -> Result<Body, String> {
    let mut size = [0; 4];
    read_exact(io, &mut size, t)?;
    let size = u32::from_le_bytes(size) as usize;
    kind.check(size)?;
    let mut data = Vec::new();
    data.try_reserve_exact(size).map_err(|_| "raw allocation failed")?;
    data.resize(size, 0);
    read_exact(io, &mut data, t)?;
    Ok(Body::new(kind, data)?)
}

impl<S: Read + Write> Exchange<'_, S> {
    pub fn raw_client(
        mut self,
        aname: &str,
        uname: &str,
        msg1: &Body,
    ) -> Result<(Body, [u8; 32]), String> {
        let mut t = Blake3::new();
        msg1.expect(Kind::Msg1)?;
        let mut hello = MAGIC.to_vec();
        put_str(&mut hello, aname)?;
        put_str(&mut hello, uname)?;
        hello.extend_from_slice(&(msg1.len() as u32).to_le_bytes());
        send(&mut self, &hello, &mut t)?;
        send(&mut self, msg1, &mut t)?;
        let mut status = [0];
        read_exact(&mut self, &mut status, &mut t)?;
        match status[0] {
            0 => {
                let body = receive(&mut self, Kind::Msg2, &mut t)?;
                self.active()?;
                Ok((body, t.finalize()))
            }
            1 => Err(format!("server refused: {}", get_str(&mut self, &mut t)?)),
            _ => Err("invalid raw status".into()),
        }
    }

    /// Names are untrusted. `respond` must check the service, peer and policy
    /// before returning an accepted reply. Never reflect private errors.
    pub fn raw_server<T>(
        mut self,
        respond: impl FnOnce(&str, &str, &Body) -> Result<(Body, T), String>,
    ) -> Result<(T, [u8; 32]), String> {
        let mut t = Blake3::new();
        let mut magic = [0; 8];
        read_exact(&mut self, &mut magic, &mut t)?;
        if &magic != MAGIC {
            return Err("expected r9mesh3".into());
        }
        let aname = get_str(&mut self, &mut t)?;
        let uname = get_str(&mut self, &mut t)?;
        let msg1 = receive(&mut self, Kind::Msg1, &mut t)?;
        self.active()?;
        let response = respond(&aname, &uname, &msg1).and_then(|pair| {
            pair.0.expect(Kind::Msg2)?;
            Ok(pair)
        });
        let (msg2, result) = match response {
            Ok(pair) => pair,
            Err(e) => {
                send(&mut self, b"\x01\x07\x00refused", &mut t)?;
                return Err(e);
            }
        };
        let mut status = [0; 5];
        status[1..].copy_from_slice(&(msg2.len() as u32).to_le_bytes());
        send(&mut self, &status, &mut t)?;
        send(&mut self, &msg2, &mut t)?;
        self.active()?;
        Ok((result, t.finalize()))
    }
}
