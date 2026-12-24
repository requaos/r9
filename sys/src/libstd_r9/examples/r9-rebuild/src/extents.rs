#![forbid(unsafe_code)]

//! Board-specific firmware/reserved extent manifest.
//!
//! The manifest is the single source for the RV2 SD layout: image packaging
//! ingests the same file in Nix, and the partition planner and same-SD
//! preservation logic parse it here instead of assuming an 8 KiB reserved
//! prefix or recomputing 9fat.

use std::collections::BTreeSet;

pub const ORANGEPI_RV2_MANIFEST: &str =
    include_str!("../../../../../../nix/hardware/boards/orangepi-rv2-extents.manifest");

const REQUIRED_REGIONS: &[&str] = &[
    "bootinfo",
    "fsbl-primary",
    "fsbl-backup",
    "opensbi",
    "uboot",
    "9fat",
    "gen-0000",
    "r9nvram",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtentKind {
    Raw,
    Firmware,
    Bootfs,
    Recovery,
    Nvram,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extent {
    pub name: String,
    pub start: u64,
    pub length: u64,
    pub kind: ExtentKind,
    pub preserve: bool,
    pub required: bool,
    pub align: u64,
    pub gpt_name: Option<String>,
}

impl Extent {
    pub fn end(&self) -> Option<u64> {
        self.start.checked_add(self.length)
    }

    pub fn overlaps(&self, other: &Extent) -> bool {
        let (Some(a_end), Some(b_end)) = (self.end(), other.end()) else {
            return true;
        };
        self.start < b_end && other.start < a_end
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardExtents {
    pub board: String,
    pub sector_size: u64,
    pub regions: Vec<Extent>,
}

fn parse_u64(text: &str) -> Result<u64, String> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| format!("bad hex number '{text}'"))
    } else {
        text.parse::<u64>().map_err(|_| format!("bad number '{text}'"))
    }
}

fn parse_kind(text: &str) -> Result<ExtentKind, String> {
    match text {
        "raw" => Ok(ExtentKind::Raw),
        "firmware" => Ok(ExtentKind::Firmware),
        "bootfs" => Ok(ExtentKind::Bootfs),
        "recovery" => Ok(ExtentKind::Recovery),
        "nvram" => Ok(ExtentKind::Nvram),
        other => Err(format!("unknown extent kind '{other}'")),
    }
}

impl BoardExtents {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut schema = None;
        let mut board = None;
        let mut sector_size = None;
        let mut regions = Vec::new();
        for (line_no, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.first().copied() {
                Some("schema") => {
                    if fields.len() != 2 || fields[1] != "1" {
                        return Err(format!("manifest:{}: only schema 1 is understood", line_no + 1));
                    }
                    schema = Some(1);
                }
                Some("board") => {
                    if fields.len() != 2 {
                        return Err(format!("manifest:{}: board takes one name", line_no + 1));
                    }
                    board = Some(fields[1].to_owned());
                }
                Some("sector-size") => {
                    if fields.len() != 2 {
                        return Err(format!("manifest:{}: sector-size takes one value", line_no + 1));
                    }
                    sector_size = Some(parse_u64(fields[1])?);
                }
                Some("region") => {
                    if fields.len() < 7 {
                        return Err(format!(
                            "manifest:{}: region needs name start length kind disposition requirement",
                            line_no + 1
                        ));
                    }
                    let name = fields[1].to_owned();
                    if name.is_empty()
                        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    {
                        return Err(format!("manifest:{}: bad region name '{name}'", line_no + 1));
                    }
                    let start = parse_u64(fields[2])?;
                    let length = parse_u64(fields[3])?;
                    let kind = parse_kind(fields[4])?;
                    let preserve = match fields[5] {
                        "preserve" => true,
                        "mutable" => false,
                        other => {
                            return Err(format!(
                                "manifest:{}: disposition must be preserve or mutable (got '{other}')",
                                line_no + 1
                            ))
                        }
                    };
                    let required = match fields[6] {
                        "required" => true,
                        "optional" => false,
                        other => {
                            return Err(format!(
                                "manifest:{}: requirement must be required or optional (got '{other}')",
                                line_no + 1
                            ))
                        }
                    };
                    let mut align = None;
                    let mut gpt_name = None;
                    for option in &fields[7..] {
                        let (key, value) = option
                            .split_once('=')
                            .ok_or_else(|| format!("manifest:{}: expected key=value", line_no + 1))?;
                        match key {
                            "align" => align = Some(parse_u64(value)?),
                            "gpt" => gpt_name = Some(value.to_owned()),
                            other => {
                                return Err(format!(
                                    "manifest:{}: unknown option '{other}'",
                                    line_no + 1
                                ))
                            }
                        }
                    }
                    let align = align.ok_or_else(|| {
                        format!("manifest:{}: region {name} needs align=", line_no + 1)
                    })?;
                    regions.push(Extent {
                        name,
                        start,
                        length,
                        kind,
                        preserve,
                        required,
                        align,
                        gpt_name,
                    });
                }
                Some(other) => {
                    return Err(format!("manifest:{}: unknown record '{other}'", line_no + 1))
                }
                None => {}
            }
        }
        if schema != Some(1) {
            return Err("manifest: missing schema 1".to_owned());
        }
        let board = board.ok_or("manifest: missing board")?;
        let sector_size = sector_size.ok_or("manifest: missing sector-size")?;
        let extents = BoardExtents { board, sector_size, regions };
        extents.validate()?;
        Ok(extents)
    }

    pub fn orangepi_rv2() -> Result<Self, String> {
        let extents = Self::parse(ORANGEPI_RV2_MANIFEST)?;
        if extents.board != "orangepi_rv2" {
            return Err(format!(
                "manifest board '{}' is not orangepi_rv2",
                extents.board
            ));
        }
        Ok(extents)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.board.is_empty() {
            return Err("manifest: empty board".to_owned());
        }
        if self.sector_size == 0 || !self.sector_size.is_power_of_two() {
            return Err(format!("manifest: bad sector-size {}", self.sector_size));
        }
        let mut names = BTreeSet::new();
        for region in &self.regions {
            if !names.insert(region.name.as_str()) {
                return Err(format!("manifest: duplicate region '{}'", region.name));
            }
            if region.length == 0 {
                return Err(format!("manifest: region '{}' has zero length", region.name));
            }
            let end = region
                .end()
                .ok_or_else(|| format!("manifest: region '{}' overflows u64", region.name))?;
            if end == 0 {
                return Err(format!("manifest: region '{}' end overflow", region.name));
            }
            if region.align == 0 {
                return Err(format!("manifest: region '{}' align 0", region.name));
            }
            if region.align > 1 {
                if region.start % region.align != 0 {
                    return Err(format!(
                        "manifest: region '{}' start {:#x} not aligned to {:#x}",
                        region.name, region.start, region.align
                    ));
                }
                if region.length % region.align != 0 {
                    return Err(format!(
                        "manifest: region '{}' length {:#x} not aligned to {:#x}",
                        region.name, region.length, region.align
                    ));
                }
            }
            if region.kind != ExtentKind::Raw && region.start % self.sector_size != 0 {
                return Err(format!(
                    "manifest: region '{}' start not sector aligned",
                    region.name
                ));
            }
            if region.kind != ExtentKind::Raw && region.length % self.sector_size != 0 {
                return Err(format!(
                    "manifest: region '{}' length not sector aligned",
                    region.name
                ));
            }
            if let Some(gpt) = &region.gpt_name {
                if gpt.is_empty()
                    || gpt.len() > 72
                    || gpt.contains('/')
                    || gpt.bytes().any(|b| b < 0x20 || b > 0x7e)
                {
                    return Err(format!("manifest: region '{}' bad gpt name", region.name));
                }
            }
        }
        for name in REQUIRED_REGIONS {
            if !names.contains(name) {
                return Err(format!("manifest: required region '{name}' is missing"));
            }
        }
        for (index, left) in self.regions.iter().enumerate() {
            for right in &self.regions[index + 1..] {
                if left.overlaps(right) {
                    return Err(format!(
                        "manifest: regions '{}' and '{}' overlap",
                        left.name, right.name
                    ));
                }
            }
        }
        let r9nvram = self.region("r9nvram").ok_or("manifest: missing r9nvram")?;
        if r9nvram.preserve {
            return Err("manifest: r9nvram must be mutable, not preserved".to_owned());
        }
        for name in ["bootinfo", "fsbl-primary", "fsbl-backup", "opensbi", "uboot", "9fat", "gen-0000"] {
            let region = self.region(name).ok_or_else(|| format!("manifest: missing {name}"))?;
            if !region.preserve || !region.required {
                return Err(format!(
                    "manifest: region '{name}' must be preserve required"
                ));
            }
        }
        if self.region("bootinfo").is_some_and(|r| r.kind != ExtentKind::Raw) {
            return Err("manifest: bootinfo must be kind raw".to_owned());
        }
        if self.region("9fat").is_some_and(|r| r.kind != ExtentKind::Bootfs) {
            return Err("manifest: 9fat must be kind bootfs".to_owned());
        }
        if self.region("gen-0000").is_some_and(|r| r.kind != ExtentKind::Recovery) {
            return Err("manifest: gen-0000 must be kind recovery".to_owned());
        }
        if self.region("r9nvram").is_some_and(|r| r.kind != ExtentKind::Nvram) {
            return Err("manifest: r9nvram must be kind nvram".to_owned());
        }
        Ok(())
    }

    pub fn region(&self, name: &str) -> Option<&Extent> {
        self.regions.iter().find(|region| region.name == name)
    }

    pub fn preserved(&self) -> impl Iterator<Item = &Extent> {
        self.regions.iter().filter(|region| region.preserve)
    }

    /// First byte after every manifest region (mutable and preserved).
    pub fn data_start(&self) -> Result<u64, String> {
        let end = self
            .regions
            .iter()
            .map(|region| region.end().ok_or_else(|| format!("region '{}' overflow", region.name)))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .max()
            .unwrap_or(0);
        Ok(end)
    }

    /// Every preserved range, sorted and merged (validation already rejects
    /// overlaps, so this is a defensive merge for callers).
    pub fn preserved_ranges(&self) -> Vec<(u64, u64)> {
        let mut ranges: Vec<(u64, u64)> = self
            .preserved()
            .filter_map(|region| region.end().map(|end| (region.start, end)))
            .collect();
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (start, end) in ranges {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
                continue;
            }
            merged.push((start, end));
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rv2_manifest_parses_and_has_exact_extents() {
        let ext = BoardExtents::orangepi_rv2().unwrap();
        assert_eq!(ext.sector_size, 512);
        assert_eq!(ext.region("bootinfo").unwrap().start, 0);
        assert_eq!(ext.region("bootinfo").unwrap().length, 0x50);
        assert_eq!(ext.region("fsbl-primary").unwrap().start, 0x20000);
        assert_eq!(ext.region("fsbl-primary").unwrap().length, 0x40000);
        assert_eq!(ext.region("fsbl-backup").unwrap().start, 0x80000);
        assert_eq!(ext.region("opensbi").unwrap().start, 0x100000);
        assert_eq!(ext.region("opensbi").unwrap().length, 0x80000);
        assert_eq!(ext.region("uboot").unwrap().start, 0x180000);
        assert_eq!(ext.region("uboot").unwrap().length, 0x200000);
        assert_eq!(ext.region("9fat").unwrap().start, 0x400000);
        assert_eq!(ext.region("9fat").unwrap().length, 0x8000000);
        assert_eq!(ext.region("gen-0000").unwrap().start, 0x8400000);
        assert_eq!(ext.region("gen-0000").unwrap().length, 0x4000000);
        assert_eq!(ext.region("r9nvram").unwrap().start, 0xc400000);
        assert_eq!(ext.region("r9nvram").unwrap().length, 0x400000);
        assert!(!ext.region("r9nvram").unwrap().preserve);
        assert_eq!(ext.data_start().unwrap(), 0xc800000);
        assert_eq!(ext.region("opensbi").unwrap().gpt_name.as_deref(), Some("opensbi"));
        assert_eq!(ext.preserved_ranges().len(), 5);
    }

    #[test]
    fn validation_rejects_overlap_alignment_overflow_and_missing_regions() {
        let base = ORANGEPI_RV2_MANIFEST.to_owned();
        let overlap = base.replace("region env           0x060000  0x010000", "region env           0x050000  0x010000");
        assert!(BoardExtents::parse(&overlap).unwrap_err().contains("overlap"));
        let align = base.replace("region opensbi       0x100000  0x080000", "region opensbi       0x100800  0x080000");
        assert!(BoardExtents::parse(&align).unwrap_err().contains("not aligned"));
        let overflow = base.replace("region uboot         0x180000  0x200000", "region uboot         0xffffffffffff0000 0x200000");
        assert!(BoardExtents::parse(&overflow).unwrap_err().contains("overflow"));
        let missing = base.replace("region 9fat          0x400000  0x8000000 bootfs    preserve required align=0x100000 gpt=bootfs\n", "");
        assert!(BoardExtents::parse(&missing).unwrap_err().contains("9fat"));
        let mutable = base.replace("region gen-0000      0x8400000 0x4000000 recovery  preserve", "region gen-0000      0x8400000 0x4000000 recovery  mutable ");
        assert!(BoardExtents::parse(&mutable).is_err());
    }
}
