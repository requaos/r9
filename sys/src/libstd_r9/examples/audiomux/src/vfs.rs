//! The synthetic `/dev/audio`, `/dev/audioctl` and `/dev/audiostat`
//! 9P2000 server (`docs/r9-network-audio.md` §2, §5, §7).
//!
//! One server exports the three files at its root. `/dev/audio` takes PCM
//! from any number of clients through the mixer; `/dev/audioctl` carries
//! the device parameters and the sink commands; `/dev/audiostat` reads the
//! 64-byte binary record at offset zero and the text status from offset 64.

use std::collections::BTreeMap;

use r9_9p::{
    DMDIR, Fid, Handler, ORDWR, OREAD, OWRITE, Qid, Result, STREAM_OPEN_READ, STREAM_OPEN_WRITE,
    Stat, VolatilityClass,
};

use crate::mixer::Mixer;
use crate::ring::PcmFormat;
use crate::stat::{AudioErr, AudioStatRecord, RECORD_LEN};
use crate::sync::{AudioSink, DEFAULT_SAFETY_NS, SimSink, SyncSession};

/// The root directory's qid path.
pub const Q_ROOT: u64 = 0;
/// `/dev/audio`'s qid path.
pub const Q_AUDIO: u64 = 1;
/// `/dev/audioctl`'s qid path.
pub const Q_CTL: u64 = 2;
/// `/dev/audiostat`'s qid path.
pub const Q_STAT: u64 = 3;

/// The text status begins at this offset of `/dev/audiostat`.
pub const STAT_TEXT_OFFSET: usize = RECORD_LEN;

/// What an open fid holds.
#[derive(Clone, Debug)]
pub enum OpenFile {
    /// A mixer stream.
    Audio { stream: u32, readable: bool, writable: bool },
    /// A control file with a partial line pending.
    Ctl { pending: Vec<u8> },
    /// A telemetry file.
    Stat,
}

#[derive(Clone, Copy, Debug)]
struct OpenStream {
    fid: u32,
    mixer_stream: u32,
    readable: bool,
    writable: bool,
    committed: u64,
}

/// The 30-bit credit field of `EXT_STREAM_PRIO`.
const MAX_STREAM_CREDIT: u32 = 0x3fff_ffff;

fn credit_from_bytes(bytes: usize) -> u32 {
    u32::try_from(bytes.min(MAX_STREAM_CREDIT as usize)).unwrap_or(MAX_STREAM_CREDIT)
}

fn check_deadline(deadline_ns: Option<u64>) -> Result<()> {
    if deadline_ns == Some(0) {
        return Err("stream deadline expired".into());
    }
    Ok(())
}

/// The device behind the files: a mixer feeding a synchronized set of
/// endpoints.
pub struct AudioServer {
    format: PcmFormat,
    safety_ns: u64,
    volume: u8,
    mixer: Mixer,
    session: SyncSession,
}

impl AudioServer {
    /// A device with no sinks.
    pub fn new(format: PcmFormat) -> Result<AudioServer, String> {
        AudioServer::with_sinks(format, Vec::new(), DEFAULT_SAFETY_NS)
    }

    /// A device over the given sinks.
    pub fn with_sinks(
        format: PcmFormat,
        sinks: Vec<Box<dyn AudioSink>>,
        safety_ns: u64,
    ) -> Result<AudioServer, String> {
        format.validate().map_err(|error| error.to_string())?;
        let mixer = Mixer::new(format);
        let session = SyncSession::new(format, sinks, safety_ns)?;
        Ok(AudioServer { format, safety_ns, volume: 100, mixer, session })
    }

    /// The device format.
    pub fn format(&self) -> PcmFormat {
        self.format
    }

    /// The master volume, 0–100.
    pub fn volume(&self) -> u8 {
        self.volume
    }

    /// The live endpoint names.
    pub fn sink_names(&self) -> Vec<&str> {
        self.session.names()
    }

    /// One endpoint's telemetry.
    pub fn stat_for(&self, name: &str) -> Option<AudioStatRecord> {
        self.session.stat_of(name)
    }

    /// The record `/dev/audiostat` reads: the first endpoint's, or the
    /// idle device's when no endpoint is attached.
    pub fn stat(&self) -> AudioStatRecord {
        match self.session.names().first() {
            Some(name) => self.session.stat_of(name).unwrap_or_default(),
            None => AudioStatRecord::new(
                self.format.sample_rate,
                self.format.channels,
                self.format.bit_depth,
            ),
        }
    }

    /// The text `/dev/audioctl` reads.
    pub fn ctl_text(&self) -> String {
        let mut text = format!(
            "speed {}\nchannels {}\nbits {}\nvolume {}\nsinks {}\n",
            self.format.sample_rate,
            self.format.channels,
            self.format.bit_depth,
            self.volume,
            self.session.names().len()
        );
        for name in self.session.names() {
            if let Some((rtt_ns, drift_ppb, volume)) = self.session.sink_description(name) {
                text.push_str(&format!(
                    "sink {} rtt_ms={} drift_ppb={} volume={}\n",
                    name,
                    rtt_ns / 1_000_000,
                    drift_ppb,
                    volume
                ));
            }
        }
        text
    }

    fn open_stream(&mut self, id: u32) {
        let capacity = (self.format.sample_rate as usize / 2).max(1024);
        if self.mixer.add_stream(id, capacity) {
            self.mixer.set_volume(id, self.volume);
        }
    }

    fn close_stream(&mut self, id: u32) {
        self.mixer.remove_stream(id);
    }

    /// Queue PCM from one open stream.
    pub fn write(&mut self, stream: u32, pcm: &[u8]) -> usize {
        self.mixer.write(stream, pcm)
    }

    /// The ring room left on one open stream, in bytes.
    pub fn stream_free_bytes(&self, stream: u32) -> Option<usize> {
        self.mixer.free_bytes(stream)
    }

    /// Mix one epoch of client audio, fan it out to the endpoints, and
    /// advance their clocks.
    pub fn tick(&mut self, dt_ns: u64) {
        let frames = (self.format.sample_rate as u64 * dt_ns / 1_000_000_000) as usize;
        let frame_bytes = self.format.frame_bytes();
        let mut pcm = vec![0u8; frames * frame_bytes];
        self.mixer.mix_bytes(frames, &mut pcm);
        self.session.push_source(&pcm);
        self.session.tick(dt_ns);
    }

    /// The session, for host tests that inspect phase error.
    pub fn session(&self) -> &SyncSession {
        &self.session
    }

    /// Set the master volume and every live stream's volume.
    pub fn set_volume(&mut self, percent: u8) {
        self.volume = percent.min(100);
        for id in self.mixer.stream_ids() {
            self.mixer.set_volume(id, self.volume);
        }
        self.session.set_all_volumes(self.volume);
    }

    /// Execute one line of `/dev/audioctl`:
    ///
    /// ```text
    /// speed <rate>
    /// channels <1|2|6>
    /// bits <16|24>
    /// volume <0..100>
    /// add-sink <name> <rtt_ms> <drift_ppb> [hw_delay_ms]
    /// remove-sink <name>
    /// ```
    pub fn apply_ctl_line(&mut self, line: &str) -> Result<(), String> {
        let mut words = line.split_whitespace();
        let Some(command) = words.next() else {
            return Ok(());
        };
        match command {
            "speed" => {
                let rate: u32 = words
                    .next()
                    .ok_or("audioctl: speed needs a rate")?
                    .parse()
                    .map_err(|_| "audioctl: speed is not a number".to_string())?;
                self.set_format(
                    PcmFormat::new(rate, self.format.channels, self.format.bit_depth)
                        .map_err(|error| error.to_string())?,
                )
            }
            "channels" => {
                let channels: u8 = words
                    .next()
                    .ok_or("audioctl: channels needs a count")?
                    .parse()
                    .map_err(|_| "audioctl: channels is not a number".to_string())?;
                self.set_format(
                    PcmFormat::new(self.format.sample_rate, channels, self.format.bit_depth)
                        .map_err(|error| error.to_string())?,
                )
            }
            "bits" => {
                let bits: u8 = words
                    .next()
                    .ok_or("audioctl: bits needs a depth")?
                    .parse()
                    .map_err(|_| "audioctl: bits is not a number".to_string())?;
                self.set_format(
                    PcmFormat::new(self.format.sample_rate, self.format.channels, bits)
                        .map_err(|error| error.to_string())?,
                )
            }
            "volume" => {
                let percent: u8 = words
                    .next()
                    .ok_or("audioctl: volume needs a percentage")?
                    .parse()
                    .map_err(|_| "audioctl: volume is not a number".to_string())?;
                self.set_volume(percent);
                Ok(())
            }
            "add-sink" => {
                let name = words.next().ok_or("audioctl: add-sink needs a name")?;
                let rtt_ms: u64 = words
                    .next()
                    .ok_or("audioctl: add-sink needs rtt_ms")?
                    .parse()
                    .map_err(|_| "audioctl: rtt_ms is not a number".to_string())?;
                let drift_ppb: i32 = words
                    .next()
                    .ok_or("audioctl: add-sink needs drift_ppb")?
                    .parse()
                    .map_err(|_| "audioctl: drift_ppb is not a number".to_string())?;
                let hw_delay_ms: u64 = match words.next() {
                    Some(value) => value
                        .parse()
                        .map_err(|_| "audioctl: hw_delay_ms is not a number".to_string())?,
                    None => 0,
                };
                let capacity = (self.format.sample_rate as usize / 5).max(1024);
                let mut sink = SimSink::new(
                    name,
                    self.format,
                    capacity,
                    rtt_ms * 1_000_000,
                    drift_ppb,
                    hw_delay_ms * 1_000_000,
                )
                .map_err(|error| error.to_string())?;
                sink.set_volume(self.volume);
                self.session.add_sink(Box::new(sink))
            }
            "remove-sink" => {
                let name = words.next().ok_or("audioctl: remove-sink needs a name")?;
                if self.session.remove_sink(name) {
                    Ok(())
                } else {
                    Err(format!("audioctl: no sink {name}"))
                }
            }
            other => Err(format!("audioctl: unknown command {other}")),
        }
    }

    fn set_format(&mut self, format: PcmFormat) -> Result<(), String> {
        if !self.session.names().is_empty() || self.mixer.stream_count() > 0 {
            return Err("audioctl: format cannot change while streams or sinks are active".into());
        }
        let mixer = Mixer::new(format);
        let session = SyncSession::new(format, Vec::new(), self.safety_ns)?;
        self.format = format;
        self.mixer = mixer;
        self.session = session;
        Ok(())
    }

    fn file_length(&self, path: u64) -> i64 {
        match path {
            Q_CTL => self.ctl_text().len() as i64,
            Q_STAT => (RECORD_LEN + self.stat().format_text().len()) as i64,
            _ => 0,
        }
    }
}

/// The 9P handler over one [`AudioServer`].
pub struct AudioVfs {
    server: AudioServer,
    next_stream: u32,
    streams: BTreeMap<u32, OpenStream>,
}

impl AudioVfs {
    /// A server with no sinks; `/dev/audioctl`'s `add-sink` attaches them.
    pub fn new(format: PcmFormat) -> Result<AudioVfs, String> {
        AudioVfs::with_sinks(format, Vec::new())
    }

    /// A server over the given sinks.
    pub fn with_sinks(
        format: PcmFormat,
        sinks: Vec<Box<dyn AudioSink>>,
    ) -> Result<AudioVfs, String> {
        Ok(AudioVfs {
            server: AudioServer::with_sinks(format, sinks, DEFAULT_SAFETY_NS)?,
            next_stream: 1,
            streams: BTreeMap::new(),
        })
    }

    /// The device behind the files.
    pub fn server(&self) -> &AudioServer {
        &self.server
    }

    /// The device behind the files, mutably.
    pub fn server_mut(&mut self) -> &mut AudioServer {
        &mut self.server
    }

    /// One epoch of the mixer and the synchronization engine.
    pub fn tick(&mut self, dt_ns: u64) {
        self.server.tick(dt_ns);
    }

    /// `/dev/audiostat`'s text form.
    pub fn stat_text(&self) -> String {
        self.server.stat().format_text()
    }

    fn directory(&self, uid: &[u8]) -> Vec<u8> {
        let entries = [
            (b".".to_vec(), Qid::new(Qid::QTDIR, 0, Q_ROOT)),
            (b"..".to_vec(), Qid::new(Qid::QTDIR, 0, Q_ROOT)),
            (b"audio".to_vec(), Qid::new(Qid::QTFILE, 0, Q_AUDIO)),
            (b"audioctl".to_vec(), Qid::new(Qid::QTFILE, 0, Q_CTL)),
            (b"audiostat".to_vec(), Qid::new(Qid::QTFILE, 0, Q_STAT)),
        ];
        let mut listing = Vec::new();
        for (name, qid) in entries {
            let stat = self.file_stat(qid.path, &name, uid);
            if let Some(bytes) = stat.to_vec() {
                listing.extend_from_slice(&bytes);
            }
        }
        listing
    }

    fn file_stat(&self, path: u64, name: &[u8], uid: &[u8]) -> Stat {
        let dir = path == Q_ROOT;
        Stat {
            qid: Qid::new(if dir { Qid::QTDIR } else { Qid::QTFILE }, 0, path),
            mode: if dir { DMDIR | 0o755 } else { 0o666 },
            atime: 0,
            mtime: 0,
            length: self.server.file_length(path),
            name: name.to_vec(),
            uid: uid.to_vec(),
            gid: uid.to_vec(),
            muid: Vec::new(),
            ..Stat::default()
        }
    }

    fn stream_fields(&self, fid: &Fid<OpenFile>, stream_id: u32) -> Result<OpenStream> {
        if fid.qid.path != Q_AUDIO {
            return Err("streams are only supported on /dev/audio".into());
        }
        let Some(OpenFile::Audio { stream, .. }) = fid.aux.as_ref() else {
            return Err("fid is not an open audio file".into());
        };
        let Some(entry) = self.streams.get(&stream_id).copied() else {
            return Err("stream is not open".into());
        };
        if entry.fid != fid.number || entry.mixer_stream != *stream {
            return Err("stream file mismatch".into());
        }
        Ok(entry)
    }

    fn read_stat(&self, offset: usize, buf: &mut [u8]) -> usize {
        if offset < RECORD_LEN {
            let bytes = self.server.stat().to_bytes();
            let count = buf.len().min(RECORD_LEN - offset);
            buf[..count].copy_from_slice(&bytes[offset..offset + count]);
            return count;
        }
        let text = self.server.stat().format_text();
        let at = offset - RECORD_LEN;
        if at >= text.len() {
            return 0;
        }
        let count = buf.len().min(text.len() - at);
        buf[..count].copy_from_slice(&text.as_bytes()[at..at + count]);
        count
    }
}

impl Handler for AudioVfs {
    type Aux = OpenFile;

    fn name(&self) -> &str {
        "audiomux"
    }

    fn attach(&mut self, fid: &mut Fid<OpenFile>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = None;
        Ok(Qid::new(Qid::QTDIR, 0, Q_ROOT))
    }

    fn walk1(&mut self, fid: &mut Fid<OpenFile>, name: &[u8]) -> Result<Qid> {
        if fid.qid.path != Q_ROOT {
            return Err("not a directory".into());
        }
        let (path, kind) = match name {
            b"audio" => (Q_AUDIO, Qid::QTFILE),
            b"audioctl" => (Q_CTL, Qid::QTFILE),
            b"audiostat" => (Q_STAT, Qid::QTFILE),
            _ => {
                return Err(format!("file does not exist: {}", String::from_utf8_lossy(name)));
            }
        };
        Ok(Qid::new(kind, 0, path))
    }

    fn open(&mut self, fid: &mut Fid<OpenFile>, mode: u8) -> Result<(Qid, u32)> {
        let access = mode & 3;
        match fid.qid.path {
            Q_ROOT => {
                if access != OREAD {
                    return Err("permission denied".into());
                }
                fid.aux = None;
            }
            Q_AUDIO => {
                if !matches!(access, OWRITE | ORDWR) {
                    return Err("permission denied".into());
                }
                let stream = self.next_stream;
                self.next_stream = self.next_stream.wrapping_add(1).max(1);
                self.server.open_stream(stream);
                fid.aux = Some(OpenFile::Audio {
                    stream,
                    readable: access == ORDWR,
                    writable: matches!(access, OWRITE | ORDWR),
                });
            }
            Q_CTL => {
                fid.aux = Some(OpenFile::Ctl { pending: Vec::new() });
            }
            Q_STAT => {
                if access != OREAD {
                    return Err("permission denied".into());
                }
                fid.aux = Some(OpenFile::Stat);
            }
            _ => return Err("file does not exist".into()),
        }
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<OpenFile>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if fid.qid.is_dir() {
            let listing = self.directory(&fid.uid);
            if offset >= listing.len() {
                return Ok(0);
            }
            let count = buf.len().min(listing.len() - offset);
            buf[..count].copy_from_slice(&listing[offset..offset + count]);
            return Ok(count);
        }
        match &fid.aux {
            Some(OpenFile::Audio { readable, .. }) => {
                if !*readable {
                    return Err("permission denied".into());
                }
                buf.fill(0);
                Ok(buf.len())
            }
            Some(OpenFile::Ctl { .. }) => {
                let text = self.server.ctl_text();
                if offset >= text.len() {
                    return Ok(0);
                }
                let count = buf.len().min(text.len() - offset);
                buf[..count].copy_from_slice(&text.as_bytes()[offset..offset + count]);
                Ok(count)
            }
            Some(OpenFile::Stat) => Ok(self.read_stat(offset, buf)),
            None => Err("fid is not open".into()),
        }
    }

    fn write(&mut self, fid: &mut Fid<OpenFile>, _offset: i64, data: &[u8]) -> Result<u32> {
        match fid.aux.as_mut() {
            Some(OpenFile::Audio { stream, writable, .. }) => {
                if !*writable {
                    return Err("permission denied".into());
                }
                let stream = *stream;
                Ok(self.server.write(stream, data) as u32)
            }
            Some(OpenFile::Ctl { pending }) => {
                pending.extend_from_slice(data);
                let mut lines = Vec::new();
                while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    let line = String::from_utf8_lossy(&line[..line.len() - 1]).trim().to_string();
                    if !line.is_empty() {
                        lines.push(line);
                    }
                }
                for line in lines {
                    self.server.apply_ctl_line(&line)?;
                }
                Ok(data.len() as u32)
            }
            Some(OpenFile::Stat) => Err("permission denied".into()),
            None => Err("fid is not open".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<OpenFile>) -> Result<Stat> {
        let name: &[u8] = match fid.qid.path {
            Q_ROOT => b"/",
            Q_AUDIO => b"audio",
            Q_CTL => b"audioctl",
            Q_STAT => b"audiostat",
            _ => b"?",
        };
        Ok(self.file_stat(fid.qid.path, name, &fid.uid))
    }

    fn volatility(&self, _fid: &Fid<OpenFile>) -> VolatilityClass {
        VolatilityClass::Volatile
    }

    fn stream_marked(&self, fid: &Fid<OpenFile>) -> bool {
        fid.qid.path == Q_AUDIO && matches!(fid.aux.as_ref(), Some(OpenFile::Audio { .. }))
    }

    fn stream_open(
        &mut self,
        fid: &mut Fid<OpenFile>,
        stream_id: u32,
        flags: u16,
        offset: u64,
    ) -> Result<u32> {
        let open = flags & (STREAM_OPEN_READ | STREAM_OPEN_WRITE);
        if open == 0 || flags & !(STREAM_OPEN_READ | STREAM_OPEN_WRITE) != 0 {
            return Err("invalid stream open flags".into());
        }
        if self.streams.contains_key(&stream_id) {
            return Err("stream is already open".into());
        }
        let (mixer_stream, readable, writable) = {
            if fid.qid.path != Q_AUDIO {
                return Err("streams are only supported on /dev/audio".into());
            }
            let Some(OpenFile::Audio { stream, readable, writable }) = fid.aux.as_ref() else {
                return Err("fid is not an open audio file".into());
            };
            (*stream, *readable, *writable)
        };
        let want_read = open & STREAM_OPEN_READ != 0;
        let want_write = open & STREAM_OPEN_WRITE != 0;
        if want_read && !readable {
            return Err("stream is not open for reading".into());
        }
        if want_write && !writable {
            return Err("stream is not open for writing".into());
        }
        let Some(free) = self.server.stream_free_bytes(mixer_stream) else {
            return Err("unknown audio stream".into());
        };
        if free == 0 {
            return Err("stream buffer full".into());
        }
        self.streams.insert(
            stream_id,
            OpenStream {
                fid: fid.number,
                mixer_stream,
                readable: want_read,
                writable: want_write,
                committed: offset,
            },
        );
        Ok(credit_from_bytes(free))
    }

    fn stream_read(
        &mut self,
        fid: &mut Fid<OpenFile>,
        stream_id: u32,
        _offset: u64,
        count: u32,
        deadline_ns: Option<u64>,
    ) -> Result<Vec<u8>> {
        check_deadline(deadline_ns)?;
        let entry = self.stream_fields(fid, stream_id)?;
        if !entry.readable {
            return Err("stream is not open for reading".into());
        }
        Ok(vec![0u8; count as usize])
    }

    fn stream_write(
        &mut self,
        fid: &mut Fid<OpenFile>,
        stream_id: u32,
        offset: u64,
        data: &[u8],
        deadline_ns: Option<u64>,
    ) -> Result<u32> {
        check_deadline(deadline_ns)?;
        let entry = self.stream_fields(fid, stream_id)?;
        if !entry.writable {
            return Err("stream is not open for writing".into());
        }
        if offset != entry.committed {
            return Err("stream write cursor mismatch".into());
        }
        let frame_bytes = self.server.format.frame_bytes();
        if !data.len().is_multiple_of(frame_bytes) {
            return Err("stream write is not a whole number of sample frames".into());
        }
        let Some(free) = self.server.stream_free_bytes(entry.mixer_stream) else {
            return Err("unknown audio stream".into());
        };
        if data.len() > free {
            return Err("stream buffer full".into());
        }
        let written = self.server.write(entry.mixer_stream, data);
        if written != data.len() {
            return Err("stream write exceeded the ring".into());
        }
        let written =
            u32::try_from(written).map_err(|_| "stream write is too large".to_string())?;
        if let Some(entry) = self.streams.get_mut(&stream_id) {
            entry.committed = entry.committed.saturating_add(written as u64);
        }
        Ok(written)
    }

    fn stream_credit(
        &mut self,
        fid: &mut Fid<OpenFile>,
        stream_id: u32,
        _count: u32,
    ) -> Result<u32> {
        let entry = self.stream_fields(fid, stream_id)?;
        let Some(free) = self.server.stream_free_bytes(entry.mixer_stream) else {
            return Err("unknown audio stream".into());
        };
        if free == 0 {
            // serve maps Ok(0) back to the ceiling, so report no room as an error.
            return Err("stream buffer full".into());
        }
        Ok(credit_from_bytes(free))
    }

    fn stream_fin(&mut self, fid: &mut Fid<OpenFile>, stream_id: u32) -> Result<()> {
        self.stream_fields(fid, stream_id)?;
        self.streams.remove(&stream_id);
        Ok(())
    }

    fn clunked(&mut self, fid: Fid<OpenFile>) {
        if let Some(OpenFile::Audio { stream, .. }) = fid.aux {
            self.streams.retain(|_, entry| entry.fid != fid.number && entry.mixer_stream != stream);
            self.server.close_stream(stream);
        }
    }
}

/// Decode a binary record from a `/dev/audiostat` read.
pub fn decode_stat(bytes: &[u8]) -> std::result::Result<AudioStatRecord, AudioErr> {
    AudioStatRecord::from_slice(bytes)
}

const _: () = assert!(STAT_TEXT_OFFSET == 64);
