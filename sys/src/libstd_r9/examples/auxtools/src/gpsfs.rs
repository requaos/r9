//! `aux/gps/gpsfs`: a 9P view of the latest GPS fix, fed by NMEA 0183
//! sentences.

use std::fmt;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};

/// One parsed fix.
#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    /// UTC time as written, `hhmmss`.
    pub time: String,
    /// Latitude in degrees, negative south.
    pub latitude: f64,
    /// Longitude in degrees, negative west.
    pub longitude: f64,
    /// Altitude in metres, when GGA carries it.
    pub altitude: Option<f64>,
    /// Satellites in use.
    pub satellites: u8,
    /// Whether the receiver reports a valid fix.
    pub valid: bool,
}

impl fmt::Display for Fix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {:.6} {:.6} {} {}",
            self.time,
            self.latitude,
            self.longitude,
            self.altitude
                .map(|altitude| format!("{altitude:.1}"))
                .unwrap_or_else(|| String::from("nan")),
            self.satellites
        )
    }
}

/// Verify an NMEA sentence's checksum and return its fields.
pub fn parse_nmea(line: &str) -> Result<Vec<String>, String> {
    let line = line.trim();
    let Some(rest) = line.strip_prefix('$') else {
        return Err(String::from("missing $"));
    };
    let Some((body, checksum)) = rest.split_once('*') else {
        return Err(String::from("missing checksum"));
    };
    if checksum.len() < 2 {
        return Err(String::from("short checksum"));
    }
    let want = u8::from_str_radix(&checksum[..2], 16).map_err(|_| String::from("bad checksum"))?;
    let mut sum = 0u8;
    for byte in body.bytes() {
        sum ^= byte;
    }
    if sum != want {
        return Err(format!("checksum {sum:02X} != {want:02X}"));
    }
    Ok(body.split(',').map(str::to_owned).collect())
}

/// Convert `ddmm.mmmm` and a hemisphere to signed degrees.
pub fn coordinate(value: &str, hemisphere: &str) -> Result<f64, String> {
    let number: f64 = value.parse().map_err(|_| String::from("bad coordinate"))?;
    let degrees = (number / 100.0).trunc();
    let minutes = number - degrees * 100.0;
    let mut result = degrees + minutes / 60.0;
    if hemisphere.eq_ignore_ascii_case("S") || hemisphere.eq_ignore_ascii_case("W") {
        result = -result;
    }
    Ok(result)
}

/// A GGA or RMC sentence's fix.
pub fn parse_fix(line: &str, previous: Option<&Fix>) -> Result<Fix, String> {
    let fields = parse_nmea(line)?;
    let kind = fields.first().map(String::as_str).unwrap_or("");
    match kind {
        "GPGGA" | "GNGGA" => {
            if fields.len() < 10 {
                return Err(String::from("short GGA"));
            }
            let latitude = coordinate(&fields[2], &fields[3])?;
            let longitude = coordinate(&fields[4], &fields[5])?;
            let quality: u8 = fields[6].parse().unwrap_or(0);
            let satellites: u8 = fields[7].parse().unwrap_or(0);
            let altitude = fields[9].parse().ok();
            Ok(Fix {
                time: fields[1].clone(),
                latitude,
                longitude,
                altitude,
                satellites,
                valid: quality > 0,
            })
        }
        "GPRMC" | "GNRMC" => {
            if fields.len() < 8 {
                return Err(String::from("short RMC"));
            }
            let latitude = coordinate(&fields[3], &fields[4])?;
            let longitude = coordinate(&fields[5], &fields[6])?;
            Ok(Fix {
                time: fields[1].clone(),
                latitude,
                longitude,
                altitude: previous.and_then(|fix| fix.altitude),
                satellites: previous.map(|fix| fix.satellites).unwrap_or(0),
                valid: fields[2] == "A",
            })
        }
        other => Err(format!("unsupported sentence {other}")),
    }
}

/// A GPS filesystem node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    Root,
    Fix,
    Satellites,
    Stats,
    Ctl,
}

impl Node {
    fn name(self) -> &'static str {
        match self {
            Self::Root => "/",
            Self::Fix => "fix",
            Self::Satellites => "satellites",
            Self::Stats => "stats",
            Self::Ctl => "ctl",
        }
    }

    fn path(self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Fix => 2,
            Self::Satellites => 3,
            Self::Stats => 4,
            Self::Ctl => 5,
        }
    }

    fn is_dir(self) -> bool {
        self == Self::Root
    }
}

/// The GPS 9P server.
#[derive(Clone, Debug, Default)]
pub struct GpsFs {
    /// The latest fix.
    pub fix: Option<Fix>,
    /// Sentences accepted.
    pub sentences: u64,
    /// The last parse error.
    pub last_error: Option<String>,
}

impl GpsFs {
    /// A filesystem.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one or more NMEA lines.
    pub fn feed(&mut self, text: &str) {
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            match parse_fix(line, self.fix.as_ref()) {
                Ok(fix) => {
                    self.fix = Some(fix);
                    self.sentences += 1;
                    self.last_error = None;
                }
                Err(error) => self.last_error = Some(error),
            }
        }
    }

    fn qid(&self, node: Node) -> Qid {
        if node.is_dir() {
            Qid::new(Qid::QTDIR, 0, node.path())
        } else {
            Qid::new(Qid::QTFILE, 0, node.path())
        }
    }

    fn data(&self, node: Node) -> Vec<u8> {
        match node {
            Node::Fix => {
                self.fix.as_ref().map(|fix| format!("{fix}\n").into_bytes()).unwrap_or_default()
            }
            Node::Satellites => self
                .fix
                .as_ref()
                .map(|fix| format!("{}\n", fix.satellites).into_bytes())
                .unwrap_or_default(),
            Node::Stats => format!(
                "sentences {} valid {} error {}\n",
                self.sentences,
                self.fix.as_ref().is_some_and(|fix| fix.valid),
                self.last_error.as_deref().unwrap_or("")
            )
            .into_bytes(),
            Node::Ctl => Vec::new(),
            Node::Root => Vec::new(),
        }
    }

    fn stat_of(&self, node: Node) -> Stat {
        Stat {
            qid: self.qid(node),
            mode: if node.is_dir() { DMDIR | 0o555 } else { 0o666 },
            length: if node.is_dir() { 0 } else { self.data(node).len() as i64 },
            name: node.name().as_bytes().to_vec(),
            uid: b"gps".to_vec(),
            gid: b"gps".to_vec(),
            muid: b"gps".to_vec(),
            ..Stat::default()
        }
    }
}

impl Handler for GpsFs {
    type Aux = Node;

    fn name(&self) -> &str {
        "gpsfs"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(self.qid(Node::Root))
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> P9Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> P9Result<Qid> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        if name == b".." {
            fid.aux = Some(Node::Root);
            return Ok(self.qid(Node::Root));
        }
        if node != Node::Root {
            return Err(String::from("not a directory"));
        }
        let next = match name {
            b"fix" => Node::Fix,
            b"satellites" => Node::Satellites,
            b"stats" => Node::Stats,
            b"ctl" => Node::Ctl,
            _ => return Err(String::from("no such file")),
        };
        fid.aux = Some(next);
        Ok(self.qid(next))
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        let data = if node.is_dir() {
            let mut all = Vec::new();
            for child in [Node::Fix, Node::Satellites, Node::Stats, Node::Ctl] {
                if let Some(record) = self.stat_of(child).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            all
        } else {
            self.data(node)
        };
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= data.len() {
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write(&mut self, fid: &mut Fid<Node>, _offset: i64, data: &[u8]) -> P9Result<u32> {
        if fid.aux != Some(Node::Ctl) {
            return Err(String::from("permission denied"));
        }
        self.feed(&String::from_utf8_lossy(data));
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Node>) -> P9Result<Stat> {
        Ok(self.stat_of(fid.aux.ok_or_else(|| String::from("unknown fid"))?))
    }

    fn volatility(&self, _fid: &Fid<Node>) -> VolatilityClass {
        VolatilityClass::Volatile
    }

    fn stream_marked(&self, fid: &Fid<Node>) -> bool {
        fid.aux == Some(Node::Fix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{
        FID_CURRENT, Msg, NOFID, NOTAG, OREAD, STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ, Server,
        VERSION_EXTENDED,
    };

    fn compound(
        server: &mut Server<GpsFs>,
        fs: &mut GpsFs,
        tag: u16,
        ops: &[Msg],
    ) -> (u16, u16, Vec<Msg>) {
        let mut op_stream = Vec::new();
        for op in ops {
            op_stream.extend_from_slice(&op.to_vec().unwrap());
        }
        let (reply, _) = server.handle_extended(
            Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream },
            fs,
        );
        let Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
            panic!("expected Rcompound, got {reply:?}");
        };
        let mut results = Vec::new();
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            let (message, took) = Msg::decode(rest).unwrap();
            results.push(message);
            rest = &rest[took..];
        }
        (num_completed, status, results)
    }

    const GGA: &str = "$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47";
    const RMC: &str = "$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A";

    #[test]
    fn nmea_checksums_and_coordinates() {
        let fields = parse_nmea(GGA).unwrap();
        assert_eq!(fields[0], "GPGGA");
        assert!(parse_nmea("$GPGGA,1*00").is_err());
        assert!(parse_nmea("no dollar").is_err());
        let latitude = coordinate("4807.038", "N").unwrap();
        assert!((latitude - 48.1173).abs() < 1e-4);
        let longitude = coordinate("01131.000", "W").unwrap();
        assert!((longitude + 11.516_666).abs() < 1e-4);
    }

    #[test]
    fn gga_and_rmc_update_the_fix() {
        let fix = parse_fix(GGA, None).unwrap();
        assert!(fix.valid);
        assert_eq!(fix.satellites, 8);
        assert!((fix.altitude.unwrap() - 545.4).abs() < 1e-6);
        let rmc = parse_fix(RMC, Some(&fix)).unwrap();
        assert_eq!(rmc.time, "123519");
        assert_eq!(rmc.satellites, 8);
        assert_eq!(rmc.altitude, Some(545.4));
        assert_eq!(rmc.latitude, fix.latitude);
        assert!(parse_fix("$GPVTG,1*00", None).is_err());
    }

    #[test]
    fn fs_feeds_ctl_and_reads_fix_and_stats() {
        let mut fs = GpsFs::new();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ctl".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 1 }, &mut fs);
        server.handle(
            Msg::Twrite { tag: 4, fid: 1, offset: 0, data: format!("{GGA}\n").into_bytes() },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 5, fid: 0, newfid: 2, wname: vec![b"fix".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 6, fid: 2, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 7, fid: 2, offset: 0, count: 4096 }, &mut fs)
        else {
            panic!()
        };
        let text = String::from_utf8(data).unwrap();
        assert!(text.starts_with("123519 48.117300 11.516667 545.4 8"));
        assert_eq!(fs.sentences, 1);
        fs.feed("garbage\n");
        assert!(fs.last_error.is_some());
    }

    #[test]
    fn extended_nmea_stream_compound_and_volatility() {
        let mut fs = GpsFs::new();
        fs.feed(GGA);
        let mut server = Server::new();
        let version = Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        };
        let (reply, _) = server.handle_extended(version, &mut fs);
        assert!(matches!(reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED));
        let attach = Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"u".to_vec(),
            aname: Vec::new(),
        };
        let (reply, exts) = server.handle_extended(attach, &mut fs);
        assert!(matches!(reply, Msg::Rattach { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

        for (tag, name, fid) in [(2u16, "fix", 1u32), (3, "stats", 2), (4, "ctl", 3)] {
            let walk = Msg::Twalk {
                tag,
                fid: 0,
                newfid: fid,
                wname: vec![name.as_bytes().to_vec()],
            };
            let (reply, exts) = server.handle_extended(walk, &mut fs);
            assert!(matches!(reply, Msg::Rwalk { .. }));
            assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));
        }

        let (reply, exts) =
            server.handle_extended(Msg::Topen { tag: 5, fid: 1, mode: OREAD }, &mut fs);
        assert!(matches!(reply, Msg::Ropen { .. }));
        assert!(exts.stream_prio.is_some());
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

        let handle = 1u64.to_le_bytes();
        let (reply, exts) = server.handle_extended(
            Msg::Tstream {
                tag: 6,
                fid_handle: handle,
                stream_id: 1,
                offset: 0,
                count: 0,
                flags: STREAM_OPEN_READ,
                data: Vec::new(),
            },
            &mut fs,
        );
        assert!(matches!(reply, Msg::Rstream { .. }));
        assert!(exts.stream_prio.is_some());
        let (reply, _) = server.handle_extended(
            Msg::Tstream {
                tag: 7,
                fid_handle: handle,
                stream_id: 1,
                offset: 0,
                count: 4096,
                flags: STREAM_OPEN_READ | STREAM_DATA,
                data: Vec::new(),
            },
            &mut fs,
        );
        let Msg::Rstream { data, .. } = reply else { panic!() };
        let text = String::from_utf8(data).unwrap();
        assert!(text.starts_with("123519 48.117300 11.516667 545.4 8"));
        server.handle_extended(
            Msg::Tstream {
                tag: 8,
                fid_handle: handle,
                stream_id: 1,
                offset: 0,
                count: 0,
                flags: STREAM_FIN,
                data: Vec::new(),
            },
            &mut fs,
        );

        let read = Msg::Tread { tag: 9, fid: 1, offset: 0, count: 4096 };
        let Msg::Rread { data, .. } = server.handle(read, &mut fs) else { panic!() };
        assert!(String::from_utf8(data).unwrap().starts_with("123519 48.117300"));

        let ops = [
            Msg::Twalk {
                tag: 20,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"fix".to_vec()],
            },
            Msg::Tstat { tag: 21, fid: FID_CURRENT },
            Msg::Tclunk { tag: 22, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound(&mut server, &mut fs, 23, &ops);
        assert_eq!((completed, status), (3, r9_9p::COMPOUND_OK));
        assert!(matches!(results[0], Msg::Rwalk { .. }));
        assert!(matches!(results[1], Msg::Rstat { .. }));
        assert!(matches!(results[2], Msg::Rclunk { .. }));

        let ops = [
            Msg::Twalk {
                tag: 30,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"fix".to_vec()],
            },
            Msg::Topen { tag: 31, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 32, fid: FID_CURRENT, offset: 0, count: 4096 },
            Msg::Tclunk { tag: 33, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound(&mut server, &mut fs, 34, &ops);
        assert_eq!((completed, status), (4, r9_9p::COMPOUND_OK));
        assert!(matches!(
            &results[2],
            Msg::Rread { data, .. } if String::from_utf8_lossy(data).starts_with("123519")
        ));
    }
}
