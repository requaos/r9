//! The special runes of Plan 9 `keyboard.h`, as `/dev/cons` delivers them.

pub const KF: u32 = 0xF000;
pub const SPEC: u32 = 0xF800;

pub const KHOME: char = '\u{F00D}';
pub const KUP: char = '\u{F00E}';
pub const KPGUP: char = '\u{F00F}';
pub const KPRINT: char = '\u{F010}';
pub const KLEFT: char = '\u{F011}';
pub const KRIGHT: char = '\u{F012}';
pub const KDOWN: char = '\u{F800}';
pub const KVIEW: char = '\u{F800}';
pub const KPGDOWN: char = '\u{F013}';
pub const KINS: char = '\u{F014}';
pub const KEND: char = '\u{F018}';
pub const KBS: char = '\u{0008}';
pub const KDEL: char = '\u{007F}';
pub const KESC: char = '\u{001B}';
pub const KEOF: char = '\u{0004}';
