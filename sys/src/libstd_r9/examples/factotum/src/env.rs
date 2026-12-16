//! Injectable environment trait for the pure `factotum` core.
//!
//! Host unit tests and the Harvey C oracle plug in a deterministic mock
//! environment; the thin r9 shell (`src/main.rs`) plugs in `#c/urandom`,
//! `#¤/caphash`, `/net/cs` + `/lib/ndb/local` + `TcpStream`, and wall time.

use crate::cap::SHA1_LEN;
use crate::wire::{TICKETLEN, TICKREQLEN};

/// External system effects used by `factotum`'s core.
pub trait Env {
    /// Fill `dst` with random bytes (`#c/urandom` on r9).
    fn fill_random(&mut self, dst: &mut [u8]);

    /// Register a 20-byte capability hash with `#¤/caphash`.  Returns `true`
    /// if the hash was accepted; `false` leaves `AuthInfo.cap` empty (matching
    /// Harvey's `mkcap` returning `nil`).
    fn register_caphash(&mut self, hash: &[u8; SHA1_LEN]) -> bool;

    /// Fetch `2 * TICKETLEN` (144) bytes of tickets from `authsrv` for
    /// `authdom` given the 141-byte wire `Ticketreq` (`getastickets`).
    fn get_as_tickets(
        &mut self,
        authdom: &str,
        trbuf: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String>;

    /// Current Unix timestamp in seconds for 9P `Stat` `atime`/`mtime`.
    fn now_secs(&self) -> u32 {
        0
    }

    /// Seconds since 1970, for the CRL date sanity check.
    fn now_unix(&self) -> u64 {
        u64::from(self.now_secs())
    }

    /// A file's mtime in seconds since 1970 (`None`: unknown).
    fn file_mtime(&mut self, _path: &str) -> Option<u64> {
        None
    }

    /// Read a CRL or certificate file (`/n/dom/<dom>/revoked.roar` on r9).
    /// The pure core defaults to refusing; the thin r9 shell reads the path.
    fn read_file(&mut self, _path: &str) -> Result<Vec<u8>, String> {
        Err("file reads are not available in this environment".to_string())
    }

    /// Optional debug output sink when `debug` is enabled.
    fn debug_log(&mut self, _line: &str) {}

    /// The Argon2id cost ctl `seal` uses; host tests lower it.
    fn vault_kdf(&self) -> crate::vault::KdfParams {
        crate::vault::DEFAULT_KDF
    }

    /// Write a sealed vault (ctl `seal`).  The pure core defaults to refusing.
    fn write_file(&mut self, _path: &str, _data: &[u8]) -> Result<(), String> {
        Err("file writes are not available in this environment".to_string())
    }
}
