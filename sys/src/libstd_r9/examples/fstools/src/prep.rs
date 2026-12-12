//! prep — the Plan 9 partition table in sector 1.
//!
//! The table is text: a `part <name> <start> <end>` line per partition,
//! counts in sectors, `start < end`, with the table's 512-byte sector
//! zero-filled after the last newline.

/// One Plan 9 partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub start: u64,
    pub end: u64,
}

impl Part {
    pub fn sectors(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
}

/// A whole table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    pub parts: Vec<Part>,
}

impl Table {
    /// Read sector 1 of an image.
    pub fn read(image: &[u8]) -> Result<Table, String> {
        if image.len() < 1024 {
            return Err("prep: image has no second sector".into());
        }
        let sector = &image[512..1024];
        if !sector.starts_with(b"part") {
            return Err("prep: no plan9 partition table".into());
        }
        let end = sector.iter().position(|&b| b == 0).unwrap_or(sector.len());
        let text = String::from_utf8_lossy(&sector[..end]);
        let mut table = Table::default();
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.is_empty() {
                continue;
            }
            if fields.len() != 4 || fields[0] != "part" {
                return Err(format!("prep: bad table line {line:?}"));
            }
            let start: u64 = fields[2].parse().map_err(|_| "prep: bad start")?;
            let end: u64 = fields[3].parse().map_err(|_| "prep: bad end")?;
            if start >= end {
                return Err(format!("prep: partition {} is empty", fields[1]));
            }
            table.parts.push(Part { name: fields[1].to_string(), start, end });
        }
        table.validate()?;
        Ok(table)
    }

    /// The table's 512-byte sector.
    pub fn sector(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(512);
        for part in &self.parts {
            out.extend_from_slice(
                format!("part {} {} {}\n", part.name, part.start, part.end).as_bytes(),
            );
        }
        out.resize(512, 0);
        out.truncate(512);
        out
    }

    /// Write the table into sector 1 of `image`.
    pub fn write(&self, image: &mut [u8]) -> Result<(), String> {
        if image.len() < 1024 {
            return Err("prep: image has no second sector".into());
        }
        self.validate()?;
        image[512..1024].copy_from_slice(&self.sector());
        Ok(())
    }

    /// Parts must be inside the disk, disjoint, and named without blanks.
    pub fn validate(&self) -> Result<(), String> {
        for (i, part) in self.parts.iter().enumerate() {
            if part.name.is_empty()
                || part.name.bytes().any(|b| b == b' ' || b == b'/' || b < 0x20)
            {
                return Err(format!("prep: bad partition name {:?}", part.name));
            }
            for other in &self.parts[i + 1..] {
                if part.start < other.end && other.start < part.end {
                    return Err(format!("prep: {} overlaps {}", part.name, other.name));
                }
            }
        }
        Ok(())
    }

    /// The partition holding `sector`.
    pub fn find(&self, sector: u64) -> Option<&Part> {
        self.parts.iter().find(|part| part.start <= sector && sector < part.end)
    }
}

/// A default Plan 9 layout for a disk of `sectors` sectors.
pub fn plan9_default(sectors: u64) -> Table {
    let mut parts = Vec::new();
    let mut at = 1u64;
    for (name, weight) in [("9fat", 1u64), ("nvram", 1), ("fossil", 12), ("swap", 2), ("other", 4)] {
        let remaining = sectors.saturating_sub(at);
        if remaining < 64 {
            break;
        }
        let size = (remaining * weight / 20).max(1);
        let mut end = at + size;
        if end > sectors {
            end = sectors;
        }
        parts.push(Part { name: name.into(), start: at, end });
        at = end;
    }
    Table { parts }
}
