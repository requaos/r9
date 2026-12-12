//! `aux/gps/gpsfs`: a 9P view of the latest GPS fix, fed by NMEA 0183
//! sentences.

use std::fmt;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat};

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, NOFID, Server};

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
}
