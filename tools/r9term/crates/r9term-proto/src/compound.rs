//! The prefix-atomic `Tcompound`/`Rcompound` (130/131) framing.
//!
//! `Tcompound` carries a sequence of complete 9P request frames; the
//! server evaluates them in order and reports how many completed before
//! the first refusal.

#![forbid(unsafe_code)]

/// The `Tcompound` opcode.
pub const TCOMPOUND: u8 = 130;
/// The `Rcompound` opcode.
pub const RCOMPOUND: u8 = 131;
/// The ephemeral register naming the previous operation's fid.
pub const FID_CURRENT: u32 = 0xFFFF_FFFE;

/// A parsed compound request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompoundRequest {
    pub tag: u16,
    pub ops: Vec<Vec<u8>>,
}

impl CompoundRequest {
    /// Parse a complete `Tcompound` frame.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() < 9 {
            return Err("truncated Tcompound");
        }
        let size = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if size != buf.len() {
            return Err("bad Tcompound size");
        }
        if buf[4] != TCOMPOUND {
            return Err("not a Tcompound");
        }
        let tag = u16::from_le_bytes([buf[5], buf[6]]);
        let count = u16::from_le_bytes([buf[7], buf[8]]) as usize;
        // Each nested frame needs at least size, type and tag before we reserve slots.
        let max_possible_ops = (buf.len() - 9) / 7;
        if count > max_possible_ops {
            return Err("compound op count exceeds buffer capacity");
        }
        let mut ops = Vec::with_capacity(count);
        let mut pos = 9;
        for _ in 0..count {
            if pos + 4 > buf.len() {
                return Err("truncated compound op size");
            }
            let op_size = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
            if op_size < 7 || pos + op_size > buf.len() {
                return Err("bad compound op size");
            }
            let op = buf[pos..pos + op_size].to_vec();
            if op[4] < 100 || op[4] > 127 {
                return Err("compound op is not a request");
            }
            ops.push(op);
            pos += op_size;
        }
        if pos != buf.len() {
            return Err("trailing bytes after compound ops");
        }
        Ok(Self { tag, ops })
    }

    /// Encode the request.
    pub fn to_bytes(&self) -> Vec<u8> {
        let total = 9 + self.ops.iter().map(Vec::len).sum::<usize>();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.push(TCOMPOUND);
        out.extend_from_slice(&self.tag.to_le_bytes());
        out.extend_from_slice(&(self.ops.len() as u16).to_le_bytes());
        for op in &self.ops {
            out.extend_from_slice(op);
        }
        out
    }
}

/// A parsed compound reply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompoundReply {
    pub tag: u16,
    pub completed: u16,
    pub status: u16,
    pub results: Vec<Vec<u8>>,
}

impl CompoundReply {
    /// Parse a complete `Rcompound` frame.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() < 11 {
            return Err("truncated Rcompound");
        }
        let size = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if size != buf.len() {
            return Err("bad Rcompound size");
        }
        if buf[4] != RCOMPOUND {
            return Err("not an Rcompound");
        }
        let tag = u16::from_le_bytes([buf[5], buf[6]]);
        let completed = u16::from_le_bytes([buf[7], buf[8]]);
        let status = u16::from_le_bytes([buf[9], buf[10]]);
        let max_possible_results = (buf.len() - 11) / 7;
        let mut results = Vec::with_capacity(max_possible_results);
        let mut pos = 11;
        while pos < buf.len() {
            if pos + 4 > buf.len() {
                return Err("truncated compound result size");
            }
            let n = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
            if n < 7 || pos + n > buf.len() {
                return Err("bad compound result size");
            }
            results.push(buf[pos..pos + n].to_vec());
            pos += n;
        }
        Ok(Self { tag, completed, status, results })
    }

    /// Encode the reply.
    pub fn to_bytes(&self) -> Vec<u8> {
        let total = 11 + self.results.iter().map(Vec::len).sum::<usize>();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.push(RCOMPOUND);
        out.extend_from_slice(&self.tag.to_le_bytes());
        out.extend_from_slice(&self.completed.to_le_bytes());
        out.extend_from_slice(&self.status.to_le_bytes());
        for result in &self.results {
            out.extend_from_slice(result);
        }
        out
    }
}

/// Replace `FID_CURRENT` with `fid` in a request frame's first fid field.
pub fn substitute_current_fid(op: &mut [u8], fid: u32) {
    if op.len() < 9 || op[4] < 100 || op[4] > 127 {
        return;
    }
    let body = 7;
    match op[4] {
        // Twalk, Tread, Twrite, Tclunk, Tremove, Tstat, Topen, Tcreate.
        110 | 112 | 114 | 116 | 118 | 120 | 122 | 124
            if op.len() >= body + 4 && op[body..body + 4] == FID_CURRENT.to_le_bytes() =>
        {
            op[body..body + 4].copy_from_slice(&fid.to_le_bytes());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let size = 7 + body.len();
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn compound_round_trips_and_reports_prefixes() {
        let walk = op(110, &2u32.to_le_bytes());
        let open = op(112, &[2, 0, 0, 2]);
        let req = CompoundRequest { tag: 9, ops: vec![walk, open] };
        let bytes = req.to_bytes();
        assert_eq!(CompoundRequest::from_bytes(&bytes), Ok(req));

        let reply = CompoundReply {
            tag: 9,
            completed: 1,
            status: 1,
            results: vec![op(111, &[0, 0, 0, 0])],
        };
        let r = reply.to_bytes();
        assert_eq!(CompoundReply::from_bytes(&r), Ok(reply));
    }

    #[test]
    fn malformed_compounds_are_refused() {
        assert_eq!(CompoundRequest::from_bytes(&[0, 1]), Err("truncated Tcompound"));
        let mut bytes = CompoundRequest { tag: 1, ops: vec![op(110, &[])] }.to_bytes();
        bytes[4] = 112;
        assert_eq!(CompoundRequest::from_bytes(&bytes), Err("not a Tcompound"));
        let mut bytes = CompoundRequest { tag: 1, ops: vec![op(110, &[])] }.to_bytes();
        bytes.push(0);
        assert_eq!(CompoundRequest::from_bytes(&bytes), Err("bad Tcompound size"));

        // Count claiming 1000 ops in a 9-byte buffer
        let bogus = [9, 0, 0, 0, TCOMPOUND, 1, 0, 0xE8, 0x03];
        assert_eq!(
            CompoundRequest::from_bytes(&bogus),
            Err("compound op count exceeds buffer capacity")
        );
    }

    #[test]
    fn current_fid_is_replaced_in_the_first_field() {
        let mut twalk = op(110, &FID_CURRENT.to_le_bytes());
        substitute_current_fid(&mut twalk, 7);
        assert_eq!(&twalk[7..11], &7u32.to_le_bytes());
    }
}
