//! The generation-1 reverse `/mnt/term` serve loop.
//!
//! `cpusrv` seals `T-messages`; this driver opens them, hands the reconstructed
//! 9P request to [`Term9pServer`], and seals the handler's reply back on the
//! same lane.  The fid table is `r9-9p`'s [`Server`], so walk, open, read,
//! write, stat and clunk semantics match the rest of the system.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use r9_9p::{Msg, Server};
use r9term_proto::handshake::{HandshakeError, ReverseTermSession};
use r9term_proto::mux::{MuxError, read_lane_frame, write_lane_frame};

use crate::devs::PlatformHost;
use crate::server::Term9pServer;

/// A refused reverse-session step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TermSessionError {
    /// The sealed session refused the frame.
    Handshake(HandshakeError),
    /// The mux or its lane framing refused the frame.
    Mux(MuxError),
    /// The transport failed.
    Io(io::ErrorKind),
    /// A decrypted body was not a complete 9P request.
    Protocol(&'static str),
}

impl From<HandshakeError> for TermSessionError {
    fn from(error: HandshakeError) -> Self {
        Self::Handshake(error)
    }
}

impl From<MuxError> for TermSessionError {
    fn from(error: MuxError) -> Self {
        Self::Mux(error)
    }
}

impl From<io::Error> for TermSessionError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

/// The `/mnt/term` responder over generation-1 sealed frames.
pub struct TermSession<H: PlatformHost> {
    session: ReverseTermSession,
    server: Server<Term9pServer<H>>,
    vfs: Term9pServer<H>,
    lanes_seen: [u64; 3],
}

impl<H: PlatformHost> TermSession<H> {
    /// Wrap the cut-over session and the synthetic device handler.
    pub fn new(session: ReverseTermSession, vfs: Term9pServer<H>) -> Self {
        Self { session, server: Server::new(), vfs, lanes_seen: [0; 3] }
    }

    /// The reverse session.
    pub fn session(&self) -> &ReverseTermSession {
        &self.session
    }

    /// The device handler.
    pub fn vfs(&self) -> &Term9pServer<H> {
        &self.vfs
    }

    /// The device handler, mutably.
    pub fn vfs_mut(&mut self) -> &mut Term9pServer<H> {
        &mut self.vfs
    }

    /// How many requests arrived on each lane.
    pub fn lanes_seen(&self) -> [u64; 3] {
        self.lanes_seen
    }

    /// Serve one request and its reply.  `Ok(false)` is clean end of file.
    pub fn step<S: Read + Write>(&mut self, conn: &mut S) -> Result<bool, TermSessionError> {
        let msize = self.session.mux.negotiated_msize();
        let mut packet = vec![0u8; msize as usize];
        let Some((lane, n)) = read_lane_frame(conn, &mut packet, msize)? else {
            return Ok(false);
        };
        self.lanes_seen[lane as usize] += 1;

        let mut frame = Vec::new();
        {
            let Some(request) = self.session.open_inbound_request(lane, &mut packet[..n])? else {
                return Ok(true);
            };
            if request.opcode == 138 || request.opcode == 139 {
                return Err(TermSessionError::Protocol("in-band re-key is not handled here"));
            }
            let size = u32::try_from(7 + request.body.len())
                .map_err(|_| TermSessionError::Protocol("request too long"))?;
            frame.extend_from_slice(&size.to_le_bytes());
            frame.push(request.opcode);
            frame.extend_from_slice(&request.tag.to_le_bytes());
            frame.extend_from_slice(request.body);
        }
        let message =
            Msg::decode(&frame).ok_or(TermSessionError::Protocol("malformed 9P request"))?;
        let reply = self.server.handle(message.0, &mut self.vfs);
        let bytes = reply.to_vec().ok_or(TermSessionError::Protocol("reply does not fit"))?;
        if bytes.len() < 7 {
            return Err(TermSessionError::Protocol("short 9P reply"));
        }
        let mut out = vec![0u8; msize as usize];
        let n = self.session.seal_outbound_reply(
            lane,
            reply.kind().number(),
            reply.tag(),
            &bytes[7..],
            &mut out,
        )?;
        write_lane_frame(conn, lane, &out[..n])?;
        Ok(true)
    }

    /// Serve until the reverse peer closes the socket.
    pub fn serve<S: Read + Write>(&mut self, conn: &mut S) -> Result<(), TermSessionError> {
        while self.step(conn)? {}
        Ok(())
    }
}
