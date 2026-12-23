//! Straight-alpha RGBA colours and the 29 themeable palette roles.

/// Straight (non-premultiplied) RGBA.  `#RRGGBB` has implicit alpha `FF`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColorError {
    /// Not `#` + 6 or 8 ASCII hex digits.
    Syntax,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 0xFF }
    }

    pub const fn from_rgb24(v: u32) -> Self {
        Self::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// Parses `#RRGGBB` or `#RRGGBBAA`, case-insensitive, alpha last.
    pub fn parse(s: &str) -> Result<Self, ColorError> {
        let hex = s.strip_prefix('#').ok_or(ColorError::Syntax)?;
        if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ColorError::Syntax);
        }
        let byte =
            |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| ColorError::Syntax);
        Ok(Self {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: if hex.len() == 8 { byte(6)? } else { 0xFF },
        })
    }

    /// Packed `0xRRGGBBAA`, the `r9_draw::Color` layout.
    pub const fn to_rrggbbaa(self) -> u32 {
        (self.r as u32) << 24 | (self.g as u32) << 16 | (self.b as u32) << 8 | self.a as u32
    }

    pub const fn is_opaque(self) -> bool {
        self.a == 0xFF
    }

    /// Straight-alpha source-over of `self` onto an opaque `below`.
    pub fn over_opaque(self, below: Rgba) -> Rgba {
        let a = self.a as u32;
        let mix = |s: u8, d: u8| ((s as u32 * a + d as u32 * (255 - a) + 127) / 255) as u8;
        Rgba::rgb(mix(self.r, below.r), mix(self.g, below.g), mix(self.b, below.b))
    }
}

macro_rules! roles {
    ($($variant:ident => $key:literal),* $(,)?) => {
        /// Themeable roles, in design §2 table order (which is also the
        /// validation and Nix assertion order).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum ColorRole { $($variant),* }

        impl ColorRole {
            pub const ALL: &'static [ColorRole] = &[$(ColorRole::$variant),*];

            /// The camelCase `theme.colors.<key>` option name.
            pub const fn key(self) -> &'static str {
                match self { $(ColorRole::$variant => $key),* }
            }

            pub fn from_key(key: &str) -> Option<Self> {
                match key { $($key => Some(ColorRole::$variant),)* _ => None }
            }
        }
    };
}

roles! {
    Desktop => "desktop",
    WindowBg => "windowBg",
    WindowBgUnfocused => "windowBgUnfocused",
    WindowFg => "windowFg",
    Cursor => "cursor",
    FocusBorder => "focusBorder",
    IdleBorder => "idleBorder",
    ScrollBg => "scrollBg",
    ScrollThumb => "scrollThumb",
    ScrollRule => "scrollRule",
    MenuBg => "menuBg",
    MenuItemBg => "menuItemBg",
    MenuBorder => "menuBorder",
    MenuHover => "menuHover",
    MenuText => "menuText",
    MenuHoverText => "menuHoverText",
    Sweep => "sweep",
    SelectionBg => "selectionBg",
    SelectionFg => "selectionFg",
    PointerFill => "pointerFill",
    PointerOutline => "pointerOutline",
    TitleBg => "titleBg",
    TitleFocused => "titleFocused",
    TitleIdle => "titleIdle",
    GpuPlaceholder => "gpuPlaceholder",
    VdbarBg => "vdbarBg",
    VdbarActive => "vdbarActive",
    VdbarTab => "vdbarTab",
    VdbarText => "vdbarText",
    VdbarBadge => "vdbarBadge",
}

impl ColorRole {
    pub const COUNT: usize = 30;
}
