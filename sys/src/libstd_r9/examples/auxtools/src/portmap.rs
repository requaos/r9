//! `aux/portmap`: a Sun RPC portmapper client (program 100000, version 2).

/// One portmapper entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    /// RPC program number.
    pub program: u32,
    /// Program version.
    pub version: u32,
    /// IP protocol, 6 TCP or 17 UDP.
    pub protocol: u32,
    /// The port.
    pub port: u32,
}

/// The portmapper's protocol constants.
pub const PROGRAM: u32 = 100_000;
/// Version.
pub const VERSION: u32 = 2;
/// TCP protocol number.
pub const IPPROTO_TCP: u32 = 6;
/// UDP protocol number.
pub const IPPROTO_UDP: u32 = 17;

/// The procedures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Procedure {
    /// Ping.
    Null = 0,
    /// Register a mapping.
    Set = 1,
    /// Remove a mapping.
    Unset = 2,
    /// Look up a port.
    GetPort = 3,
    /// List every mapping.
    Dump = 4,
}

/// An RPC transport.
pub trait Transport {
    /// Send one RPC message and return the reply.
    fn call(&mut self, message: &[u8]) -> Result<Vec<u8>, String>;
}

/// A portmapper client.
pub struct Client<T: Transport> {
    transport: T,
    xid: u32,
}

impl<T: Transport> Client<T> {
    /// A client.
    pub fn new(transport: T) -> Self {
        Self { transport, xid: 1 }
    }

    /// Ping the server.
    pub fn null(&mut self) -> Result<(), String> {
        self.call(Procedure::Null, &[])?;
        Ok(())
    }

    /// Register a mapping.
    pub fn set(&mut self, mapping: Mapping) -> Result<bool, String> {
        let mut args = Vec::new();
        encode_mapping(&mut args, mapping);
        let reply = self.call(Procedure::Set, &args)?;
        decode_bool(&reply)
    }

    /// Remove a mapping.
    pub fn unset(&mut self, mapping: Mapping) -> Result<bool, String> {
        let mut args = Vec::new();
        encode_mapping(&mut args, mapping);
        let reply = self.call(Procedure::Unset, &args)?;
        decode_bool(&reply)
    }

    /// Look up a port.
    pub fn getport(&mut self, program: u32, version: u32, protocol: u32) -> Result<u32, String> {
        let mut args = Vec::new();
        put_u32(&mut args, program);
        put_u32(&mut args, version);
        put_u32(&mut args, protocol);
        put_u32(&mut args, 0);
        let reply = self.call(Procedure::GetPort, &args)?;
        get_u32(&reply, 0)
    }

    /// List every mapping.
    pub fn dump(&mut self) -> Result<Vec<Mapping>, String> {
        let reply = self.call(Procedure::Dump, &[])?;
        let mut at = 0;
        let mut out = Vec::new();
        loop {
            let more = decode_bool(&reply[at..])?;
            at += 4;
            if !more {
                return Ok(out);
            }
            out.push(decode_mapping(&reply, &mut at)?);
        }
    }

    fn call(&mut self, procedure: Procedure, args: &[u8]) -> Result<Vec<u8>, String> {
        let xid = self.xid;
        self.xid = self.xid.wrapping_add(1);
        let mut message = Vec::with_capacity(40 + args.len());
        put_u32(&mut message, xid);
        put_u32(&mut message, 0); // CALL
        put_u32(&mut message, 2); // RPC version
        put_u32(&mut message, PROGRAM);
        put_u32(&mut message, VERSION);
        put_u32(&mut message, procedure as u32);
        put_u32(&mut message, 0); // auth none
        put_u32(&mut message, 0);
        put_u32(&mut message, 0); // verifier none
        put_u32(&mut message, 0);
        message.extend_from_slice(args);
        let reply = self.transport.call(&message)?;
        parse_reply(xid, &reply)
    }
}

fn parse_reply(xid: u32, reply: &[u8]) -> Result<Vec<u8>, String> {
    if get_u32(reply, 0)? != xid {
        return Err(String::from("xid mismatch"));
    }
    if get_u32(reply, 4)? != 1 {
        return Err(String::from("not a reply"));
    }
    let status = get_u32(reply, 8)?;
    if status != 0 {
        return Err(format!("reply status {status}"));
    }
    let mut_at = 12;
    let verifier_flavor = get_u32(reply, mut_at)?;
    let verifier_len = get_u32(reply, mut_at + 4)? as usize;
    if verifier_flavor != 0 || verifier_len != 0 {
        return Err(String::from("unexpected verifier"));
    }
    let accept = get_u32(reply, 20)?;
    if accept != 0 {
        return Err(format!("accept status {accept}"));
    }
    Ok(reply[24..].to_vec())
}

fn encode_mapping(out: &mut Vec<u8>, mapping: Mapping) {
    put_u32(out, mapping.program);
    put_u32(out, mapping.version);
    put_u32(out, mapping.protocol);
    put_u32(out, mapping.port);
}

fn decode_mapping(bytes: &[u8], at: &mut usize) -> Result<Mapping, String> {
    let mapping = Mapping {
        program: get_u32(bytes, *at)?,
        version: get_u32(bytes, *at + 4)?,
        protocol: get_u32(bytes, *at + 8)?,
        port: get_u32(bytes, *at + 12)?,
    };
    *at += 16;
    Ok(mapping)
}

fn decode_bool(bytes: &[u8]) -> Result<bool, String> {
    match get_u32(bytes, 0)? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(format!("bad bool {other}")),
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn get_u32(bytes: &[u8], at: usize) -> Result<u32, String> {
    let bytes = bytes.get(at..at + 4).ok_or_else(|| String::from("short XDR"))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mock {
        reply: Vec<u8>,
        requests: usize,
    }

    impl Transport for Mock {
        fn call(&mut self, message: &[u8]) -> Result<Vec<u8>, String> {
            self.requests += 1;
            if get_u32(message, 4)? != 0 || get_u32(message, 8)? != 2 {
                return Err(String::from("bad call"));
            }
            let mut reply = Vec::new();
            put_u32(&mut reply, get_u32(message, 0)?);
            put_u32(&mut reply, 1);
            put_u32(&mut reply, 0);
            put_u32(&mut reply, 0);
            put_u32(&mut reply, 0);
            put_u32(&mut reply, 0);
            reply.extend_from_slice(&self.reply);
            Ok(reply)
        }
    }

    #[test]
    fn getport_encodes_and_reads_a_reply() {
        let mut reply = Vec::new();
        put_u32(&mut reply, 1234);
        let mut_mock = Mock { reply, requests: 0 };
        let mut client = Client::new(mut_mock);
        assert_eq!(client.getport(100003, 3, IPPROTO_TCP).unwrap(), 1234);
        assert_eq!(client.transport.requests, 1);
    }

    #[test]
    fn set_unset_null_and_dump() {
        let mut reply = Vec::new();
        put_u32(&mut reply, 1);
        let mut client = Client::new(Mock { reply, requests: 0 });
        assert!(client.null().is_ok());
        let mut reply = Vec::new();
        put_u32(&mut reply, 1);
        client.transport.reply = reply;
        let mapping = Mapping { program: 1, version: 2, protocol: 6, port: 3 };
        assert!(client.set(mapping).unwrap());
        assert!(client.unset(mapping).unwrap());
        let mut reply = Vec::new();
        put_u32(&mut reply, 1);
        put_u32(&mut reply, 0x186a0);
        put_u32(&mut reply, 2);
        put_u32(&mut reply, 6);
        put_u32(&mut reply, 111);
        put_u32(&mut reply, 0);
        client.transport.reply = reply;
        assert_eq!(
            client.dump().unwrap(),
            vec![Mapping { program: 100_000, version: 2, protocol: 6, port: 111 }]
        );
    }

    #[test]
    fn bad_replies_are_errors() {
        assert!(parse_reply(1, &[0; 3]).is_err());
        let mut client = Client::new(Mock { reply: Vec::new(), requests: 0 });
        assert!(client.null().is_ok());
        client.transport.reply = vec![0; 1];
        assert!(client.dump().is_err());
    }
}
