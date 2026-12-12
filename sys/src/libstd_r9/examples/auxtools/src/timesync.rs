//! `aux/timesync`: an SNTP/NTP client (RFC 4330) that turns a server's
//! four timestamps into a clock offset and writes the calibrated epoch to
//! `#c/bintime`.

use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;

/// Seconds between the NTP epoch (1900) and the Unix epoch (1970).
pub const NTP_UNIX_OFFSET: u64 = 2_208_988_800;
/// The smallest NTP packet.
pub const NTP_PACKET_LEN: usize = 48;

/// An NTP timestamp: seconds since 1900 and a 32-bit fraction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NtpTime {
    /// Seconds since 1900-01-01.
    pub seconds: u32,
    /// Fraction of a second, 2^-32 units.
    pub fraction: u32,
}

impl NtpTime {
    /// A timestamp from Unix seconds and a fraction.
    pub fn from_unix(seconds: i64, fraction: u32) -> Self {
        let seconds = seconds.saturating_add(NTP_UNIX_OFFSET as i64);
        Self { seconds: seconds as u32, fraction }
    }

    /// A timestamp from a floating-point Unix time.
    pub fn from_unix_f64(unix: f64) -> Self {
        let whole = unix.floor();
        let fraction = ((unix - whole) * 4_294_967_296.0) as u32;
        Self::from_unix(whole as i64, fraction)
    }

    /// The Unix time as a float; times before 1970 are negative.
    pub fn to_unix(self) -> f64 {
        f64::from(self.seconds) - NTP_UNIX_OFFSET as f64
            + f64::from(self.fraction) / 4_294_967_296.0
    }

    /// The 64-bit wire form.
    pub fn to_u64(self) -> u64 {
        (u64::from(self.seconds) << 32) | u64::from(self.fraction)
    }

    /// From the 64-bit wire form.
    pub fn from_u64(value: u64) -> Self {
        Self { seconds: (value >> 32) as u32, fraction: value as u32 }
    }
}

/// A decoded NTP packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NtpPacket {
    /// Leap indicator, 0..3.
    pub leap: u8,
    /// Version, 3 or 4.
    pub version: u8,
    /// Mode, 3 client and 4 server.
    pub mode: u8,
    /// Stratum.
    pub stratum: u8,
    /// Poll interval, log2 seconds.
    pub poll: i8,
    /// Precision, log2 seconds.
    pub precision: i8,
    /// Root delay, 16.16 fixed point seconds.
    pub root_delay: u32,
    /// Root dispersion, 16.16 fixed point seconds.
    pub root_dispersion: u32,
    /// Reference identifier.
    pub reference_id: [u8; 4],
    /// When the server's clock was last set.
    pub reference: NtpTime,
    /// The client's transmit time, echoed.
    pub origin: NtpTime,
    /// When the server received the request.
    pub receive: NtpTime,
    /// When the server sent the reply.
    pub transmit: NtpTime,
}

impl NtpPacket {
    /// A client request carrying `transmit` as its transmit timestamp.
    pub fn request(transmit: NtpTime) -> [u8; NTP_PACKET_LEN] {
        let mut packet = [0u8; NTP_PACKET_LEN];
        packet[0] = (4 << 3) | 3;
        packet[40..48].copy_from_slice(&transmit.to_u64().to_be_bytes());
        packet
    }

    /// Decode a packet.
    pub fn decode(bytes: &[u8]) -> Result<Self, NtpError> {
        if bytes.len() < NTP_PACKET_LEN {
            return Err(NtpError::Protocol(String::from("short NTP packet")));
        }
        let first = bytes[0];
        Ok(Self {
            leap: first >> 6,
            version: (first >> 3) & 7,
            mode: first & 7,
            stratum: bytes[1],
            poll: bytes[2] as i8,
            precision: bytes[3] as i8,
            root_delay: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            root_dispersion: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            reference_id: [bytes[12], bytes[13], bytes[14], bytes[15]],
            reference: read_time(&bytes[16..24]),
            origin: read_time(&bytes[24..32]),
            receive: read_time(&bytes[32..40]),
            transmit: read_time(&bytes[40..48]),
        })
    }

    /// Encode a server reply with all four timestamps.
    pub fn reply(
        origin: NtpTime,
        receive: NtpTime,
        transmit: NtpTime,
        stratum: u8,
    ) -> [u8; NTP_PACKET_LEN] {
        let mut packet = [0u8; NTP_PACKET_LEN];
        packet[0] = (4 << 3) | 4;
        packet[1] = stratum;
        packet[2] = 6;
        packet[3] = 0xec; // -20
        packet[12..16].copy_from_slice(b"LOCL");
        packet[16..24].copy_from_slice(&transmit.to_u64().to_be_bytes());
        packet[24..32].copy_from_slice(&origin.to_u64().to_be_bytes());
        packet[32..40].copy_from_slice(&receive.to_u64().to_be_bytes());
        packet[40..48].copy_from_slice(&transmit.to_u64().to_be_bytes());
        packet
    }
}

fn read_time(bytes: &[u8]) -> NtpTime {
    NtpTime::from_u64(u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// A timesync failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NtpError {
    /// The server said something impossible.
    Protocol(String),
    /// The server is unsynchronised or refuses to serve time.
    Unusable(String),
    /// The transport failed.
    Io(String),
}

impl fmt::Display for NtpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(text) => write!(f, "protocol: {text}"),
            Self::Unusable(text) => write!(f, "unusable: {text}"),
            Self::Io(text) => write!(f, "i/o: {text}"),
        }
    }
}

impl std::error::Error for NtpError {}

/// One successful exchange.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sync {
    /// The server's stratum.
    pub stratum: u8,
    /// The clock correction, seconds (positive means the local clock is
    /// behind).
    pub offset: f64,
    /// The round-trip delay, seconds.
    pub delay: f64,
    /// The server's transmit time in Unix seconds.
    pub server_time: f64,
}

/// The standard NTP offset and delay from four timestamps.
pub fn offset_delay(t1: f64, t2: f64, t3: f64, t4: f64) -> (f64, f64) {
    let offset = ((t2 - t1) + (t3 - t4)) / 2.0;
    let delay = (t4 - t1) - (t3 - t2);
    (offset, delay)
}

/// A datagram transport.
pub trait UdpTransport {
    /// Send a request and receive one reply.
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, String>;
}

/// A clock the client reads for its own timestamps.
pub trait Clock {
    /// Unix time as a float.
    fn unix(&self) -> f64;
}

/// The system clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix(&self) -> f64 {
        crate::util::now_unix() as f64
    }
}

/// A fixed clock.
#[derive(Clone, Copy, Debug)]
pub struct FixedClock {
    /// The Unix time.
    pub unix: f64,
}

impl Clock for FixedClock {
    fn unix(&self) -> f64 {
        self.unix
    }
}

/// An SNTP client.
pub struct Client<T: UdpTransport, C: Clock> {
    /// The transport.
    pub transport: T,
    /// The local clock.
    pub clock: C,
    /// The accepted version (3 or 4; 0 accepts both).
    pub version: u8,
}

impl<T: UdpTransport, C: Clock> Client<T, C> {
    /// A client.
    pub fn new(transport: T, clock: C) -> Self {
        Self { transport, clock, version: 4 }
    }

    /// Perform one exchange and answer the correction.
    pub fn query(&mut self) -> Result<Sync, NtpError> {
        let t1 = self.clock.unix();
        let request = NtpPacket::request(NtpTime::from_unix_f64(t1));
        let response = self.transport.exchange(&request).map_err(NtpError::Io)?;
        let t4 = self.clock.unix();
        let packet = NtpPacket::decode(&response)?;
        if packet.mode != 4 {
            return Err(NtpError::Protocol(format!("mode {} is not server", packet.mode)));
        }
        if self.version != 0 && packet.version != self.version {
            return Err(NtpError::Protocol(format!(
                "version {} is not {}",
                packet.version, self.version
            )));
        }
        if packet.leap == 3 {
            return Err(NtpError::Unusable(String::from("server clock is not synchronised")));
        }
        if packet.stratum == 0 || packet.stratum > 15 {
            return Err(NtpError::Unusable(format!("stratum {}", packet.stratum)));
        }
        let origin = packet.origin.to_unix();
        if (origin - t1).abs() > 1.0 {
            return Err(NtpError::Protocol(String::from("origin timestamp mismatch")));
        }
        let t2 = packet.receive.to_unix();
        let t3 = packet.transmit.to_unix();
        let (offset, delay) = offset_delay(t1, t2, t3, t4);
        if delay < 0.0 {
            return Err(NtpError::Protocol(String::from("negative delay")));
        }
        Ok(Sync { stratum: packet.stratum, offset, delay, server_time: t3 })
    }
}

/// Where a calibrated epoch is written.
pub trait EpochSink {
    /// Write the Unix time.
    fn write_epoch(&mut self, unix: f64) -> io::Result<()>;
}

/// Write to a file, `#c/bintime` by default.
#[derive(Clone, Debug)]
pub struct FileSink {
    /// The file.
    pub path: PathBuf,
}

impl FileSink {
    /// A sink for a path.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The Plan 9 calibration file.
    pub fn bintime() -> Self {
        Self::new("#c/bintime")
    }
}

impl EpochSink for FileSink {
    fn write_epoch(&mut self, unix: f64) -> io::Result<()> {
        let mut file =
            OpenOptions::new().write(true).create(true).truncate(true).open(&self.path)?;
        write!(file, "{unix:.9}")?;
        file.flush()
    }
}

/// Apply a sync result to a sink.
pub fn apply(sync: &Sync, sink: &mut dyn EpochSink) -> io::Result<()> {
    sink.write_epoch(sync.server_time + sync.offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntp_and_unix_epochs_convert() {
        let time = NtpTime::from_unix(0, 0);
        assert_eq!(time.seconds, NTP_UNIX_OFFSET as u32);
        assert_eq!(time.to_unix(), 0.0);
        let time = NtpTime::from_unix(1_136_214_245, 0x8000_0000);
        assert!((time.to_unix() - (1_136_214_245.5)).abs() < 1e-6);
        assert_eq!(NtpTime::from_u64(time.to_u64()), time);
    }

    #[test]
    fn offset_and_delay_follow_rfc_4330() {
        // Server 10 s ahead, symmetric 100 ms round trip.
        let (offset, delay) = offset_delay(1000.0, 1010.05, 1010.06, 1000.1);
        assert!((offset - 10.005).abs() < 1e-9);
        assert!((delay - 0.09).abs() < 1e-9);
    }

    struct Mock {
        packet: Vec<u8>,
        calls: usize,
    }

    impl UdpTransport for Mock {
        fn exchange(&mut self, _request: &[u8]) -> Result<Vec<u8>, String> {
            self.calls += 1;
            Ok(self.packet.clone())
        }
    }

    #[test]
    fn client_computes_the_correction_from_a_reply() {
        let origin = NtpTime::from_unix(1000, 0);
        let receive = NtpTime::from_unix(1010, 0);
        let transmit = NtpTime::from_unix(1010, 0);
        let packet = NtpPacket::reply(origin, receive, transmit, 2).to_vec();
        let mut client = Client::new(Mock { packet, calls: 0 }, FixedClock { unix: 1000.0 });
        let sync = client.query().unwrap();
        assert_eq!(sync.stratum, 2);
        assert!((sync.offset - 10.0).abs() < 1e-6, "{sync:?}");
        assert_eq!(client.transport.calls, 1);
    }

    #[test]
    fn bad_replies_are_refused() {
        let origin = NtpTime::from_unix(1000, 0);
        let receive = NtpTime::from_unix(1000, 0);
        let transmit = NtpTime::from_unix(1000, 0);
        let mut packet = NtpPacket::reply(origin, receive, transmit, 0);
        let transport = Mock { packet: packet.to_vec(), calls: 0 };
        let mut client = Client::new(transport, FixedClock { unix: 1000.0 });
        assert!(matches!(client.query(), Err(NtpError::Unusable(_))));
        packet[1] = 1;
        packet[0] = (4 << 3) | 3; // wrong mode
        client.transport = Mock { packet: packet.to_vec(), calls: 0 };
        assert!(matches!(client.query(), Err(NtpError::Protocol(_))));
        client.transport = Mock { packet: vec![0; 10], calls: 0 };
        assert!(matches!(client.query(), Err(NtpError::Protocol(_))));
    }

    #[test]
    fn apply_writes_the_calibrated_epoch() {
        use crate::util::TempDir;
        let dir = TempDir::new("timesync").unwrap();
        let path = dir.join("bintime");
        let sync = Sync { stratum: 1, offset: 0.25, delay: 0.01, server_time: 1000.0 };
        let mut sink = FileSink::new(&path);
        apply(&sync, &mut sink).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!((text.parse::<f64>().unwrap() - 1000.25).abs() < 1e-6);
    }
}
