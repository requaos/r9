#![forbid(unsafe_code)]

//! Pure boot-generation routing for the factory installer.
//!
//! The dedicated installer generation is always `gen-0000` under
//! `/cfg/r9/generations/gen-0000`.  A configured node is recognized only by
//! an explicit, validated marker at `/cfg/r9/install-complete`, never by the
//! mere existence of `/cfg/r9/current`.
//!
//! Marker format (exactly three non-empty lines, trailing newline):
//!
//! ```text
//! R9INSTALL01
//! gen-0001
//! <64 lowercase hex BLAKE3 digest of that generation>
//! ```
//!
//! The generation must name a configured (`gen-0001` or later) generation
//! present in the generation listing, and the digest must match that
//! generation's on-disk digest.  Anything else is a torn or invalid state.

use std::fs;
use std::path::Path;

pub const INSTALLER_GENERATION: &str = "gen-0000";
pub const INSTALLER_GENERATION_NUM: u32 = 0;
pub const INSTALL_COMPLETE_PATH: &str = "/cfg/r9/install-complete";
pub const INSTALL_COMPLETE_REL_PATH: &str = "cfg/r9/install-complete";
pub const INSTALL_COMPLETE_HEADER: &str = "R9INSTALL01";
pub const INSTALLER_MANIFEST_PATH: &str =
    "/cfg/r9/generations/gen-0000/installer.manifest";
pub const INSTALLER_ASSET_DIR: &str = "/cfg/r9/generations/gen-0000";
pub const INSTALLER_LABEL: &str = "Factory installer — erases node on apply";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkerError {
    MissingHeader,
    BadHeader,
    MissingGeneration,
    BadGeneration(String),
    MissingDigest,
    BadDigest,
    ExtraLines,
}

impl std::fmt::Display for MarkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingHeader => write!(f, "install-complete marker is empty"),
            Self::BadHeader => {
                write!(f, "install-complete marker does not start with {INSTALL_COMPLETE_HEADER}")
            }
            Self::MissingGeneration => write!(f, "install-complete marker has no generation line"),
            Self::BadGeneration(value) => {
                write!(f, "install-complete marker generation '{value}' is not configured gen-NNNN")
            }
            Self::MissingDigest => write!(f, "install-complete marker has no digest line"),
            Self::BadDigest => {
                write!(f, "install-complete marker digest is not 64 lowercase hex digits")
            }
            Self::ExtraLines => write!(f, "install-complete marker has extra lines"),
        }
    }
}

impl std::error::Error for MarkerError {}

/// A validated `install-complete` marker value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallCompleteMarker {
    pub generation: String,
    pub generation_num: u32,
    pub digest: String,
}

impl InstallCompleteMarker {
    pub fn new(generation_num: u32, digest: impl Into<String>) -> Option<Self> {
        if generation_num == 0 {
            return None;
        }
        let digest = digest.into();
        if !is_digest(&digest) {
            return None;
        }
        Some(Self {
            generation: format!("gen-{generation_num:04}"),
            generation_num,
            digest,
        })
    }

    pub fn parse(text: &str) -> Result<Self, MarkerError> {
        let mut lines = text.lines();
        let header = lines.next().ok_or(MarkerError::MissingHeader)?;
        if header != INSTALL_COMPLETE_HEADER {
            return Err(MarkerError::BadHeader);
        }
        let generation_line = lines.next().ok_or(MarkerError::MissingGeneration)?;
        let generation_num = parse_canonical_generation(generation_line)
            .filter(|number| *number >= 1)
            .ok_or_else(|| MarkerError::BadGeneration(generation_line.to_owned()))?;
        let digest_line = lines.next().ok_or(MarkerError::MissingDigest)?;
        if !is_digest(digest_line) {
            return Err(MarkerError::BadDigest);
        }
        if lines.next().is_some() {
            return Err(MarkerError::ExtraLines);
        }
        Ok(Self {
            generation: format!("gen-{generation_num:04}"),
            generation_num,
            digest: digest_line.to_owned(),
        })
    }

    pub fn render(&self) -> String {
        format!("{INSTALL_COMPLETE_HEADER}\n{}\n{}\n", self.generation, self.digest)
    }
}

pub fn parse_install_complete_marker(text: &str) -> Result<InstallCompleteMarker, MarkerError> {
    InstallCompleteMarker::parse(text)
}

pub fn format_install_complete_marker(generation_num: u32, digest: &str) -> Option<String> {
    InstallCompleteMarker::new(generation_num, digest).map(|marker| marker.render())
}

/// One generation directory as seen by routing (its canonical id and, when
/// readable, its BLAKE3 digest).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationListing {
    pub generation: String,
    pub digest: Option<String>,
}

impl GenerationListing {
    pub fn new(generation: impl Into<String>, digest: Option<impl Into<String>>) -> Self {
        Self {
            generation: generation.into(),
            digest: digest.map(Into::into),
        }
    }

    pub fn number(&self) -> Option<u32> {
        parse_canonical_generation(&self.generation)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TornReason {
    MarkerInvalid,
    MissingMarkerWithCurrent,
    MarkerCurrentMismatch,
    CurrentMissing,
    CurrentPointerTorn,
    InstallerMissing,
    SelectedGenerationInvalid,
    SelectedGenerationMissing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TornFallback {
    StartInstaller,
    ConfiguredBoot { generation: String },
    LegacyBoot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    LegacyConfiguredBoot { generation: String },
    LegacyInstallFromConfig,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteDecision {
    FirstBootInstaller,
    ConfiguredBoot { generation: String },
    ExplicitInstallerReentry,
    TornState { reason: TornReason, fallback: TornFallback },
    Fallback(FallbackReason),
}

impl RouteDecision {
    /// Whether the boot should enter the gen-0000 installer wizard.
    pub fn starts_installer(&self) -> bool {
        match self {
            Self::FirstBootInstaller | Self::ExplicitInstallerReentry => true,
            Self::TornState { fallback, .. } => matches!(fallback, TornFallback::StartInstaller),
            Self::ConfiguredBoot { .. } | Self::Fallback(_) => false,
        }
    }

    /// Whether the operator explicitly selected gen-0000 (factory reset
    /// re-entry) rather than arriving from first boot or a torn marker.
    pub fn is_explicit_reentry(&self) -> bool {
        matches!(self, Self::ExplicitInstallerReentry)
    }

    pub fn configured_generation(&self) -> Option<&str> {
        match self {
            Self::ConfiguredBoot { generation } => Some(generation),
            Self::TornState { fallback: TornFallback::ConfiguredBoot { generation }, .. } => {
                Some(generation)
            }
            Self::Fallback(FallbackReason::LegacyConfiguredBoot { generation }) => Some(generation),
            _ => None,
        }
    }
}

pub fn parse_canonical_generation(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    let rest = trimmed.strip_prefix("gen-")?;
    if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number: u32 = rest.parse().ok()?;
    (format!("gen-{number:04}") == trimmed).then_some(number)
}

fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn marker_is_bound(marker: &InstallCompleteMarker, generations: &[GenerationListing]) -> bool {
    marker.generation_num >= 1
        && generations.iter().any(|entry| {
            entry.generation == marker.generation
                && entry.number() == Some(marker.generation_num)
                && entry
                    .digest
                    .as_deref()
                    .is_some_and(|digest| digest.eq_ignore_ascii_case(&marker.digest))
        })
}

fn configured_in_listing(generation: &str, generations: &[GenerationListing]) -> bool {
    generations.iter().any(|entry| {
        entry.generation == generation
            && entry.number().is_some_and(|number| number >= 1)
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CurrentPointer {
    Missing,
    Torn,
    Generation(String),
}

fn parse_current_pointer(current: Option<&str>) -> CurrentPointer {
    match current {
        None => CurrentPointer::Missing,
        Some(raw) => match parse_canonical_generation(raw) {
            Some(number) if number >= 1 => CurrentPointer::Generation(format!("gen-{number:04}")),
            _ => CurrentPointer::Torn,
        },
    }
}

fn selected_value(selected: Option<&str>) -> Option<String> {
    selected.map(str::trim).filter(|value| !value.is_empty()).map(ToOwned::to_owned)
}

fn route_without_installer(
    marker: Result<InstallCompleteMarker, MarkerError>,
    current: &CurrentPointer,
    generations: &[GenerationListing],
    selected: Option<&str>,
) -> RouteDecision {
    match marker {
        Ok(marker) if marker_is_bound(&marker, generations) => {
            if let Some(value) = selected {
                if value == INSTALLER_GENERATION {
                    return RouteDecision::TornState {
                        reason: TornReason::InstallerMissing,
                        fallback: TornFallback::ConfiguredBoot {
                            generation: marker.generation,
                        },
                    };
                }
                if configured_in_listing(value, generations) {
                    return RouteDecision::ConfiguredBoot { generation: value.to_owned() };
                }
                return RouteDecision::TornState {
                    reason: if parse_canonical_generation(&value).is_some() {
                        TornReason::SelectedGenerationMissing
                    } else {
                        TornReason::SelectedGenerationInvalid
                    },
                    fallback: TornFallback::ConfiguredBoot { generation: marker.generation },
                };
            }
            match current {
                CurrentPointer::Generation(generation) if *generation == marker.generation => {
                    RouteDecision::ConfiguredBoot { generation: marker.generation }
                }
                CurrentPointer::Missing => RouteDecision::TornState {
                    reason: TornReason::CurrentMissing,
                    fallback: TornFallback::ConfiguredBoot { generation: marker.generation },
                },
                CurrentPointer::Torn => RouteDecision::TornState {
                    reason: TornReason::CurrentPointerTorn,
                    fallback: TornFallback::ConfiguredBoot { generation: marker.generation },
                },
                CurrentPointer::Generation(_) => RouteDecision::TornState {
                    reason: TornReason::MarkerCurrentMismatch,
                    fallback: TornFallback::ConfiguredBoot { generation: marker.generation },
                },
            }
        }
        _ => match current {
            CurrentPointer::Generation(generation) => RouteDecision::Fallback(
                FallbackReason::LegacyConfiguredBoot { generation: generation.clone() },
            ),
            CurrentPointer::Missing => {
                RouteDecision::Fallback(FallbackReason::LegacyInstallFromConfig)
            }
            CurrentPointer::Torn => RouteDecision::TornState {
                reason: if marker.is_ok() {
                    TornReason::MarkerInvalid
                } else {
                    TornReason::CurrentPointerTorn
                },
                fallback: TornFallback::LegacyBoot,
            },
        },
    }
}

/// Pure routing decision from already-read marker/current text, generation
/// listing, installer presence, and an optional explicitly selected generation.
pub fn decide_route(
    marker_text: Option<&str>,
    current_text: Option<&str>,
    generations: &[GenerationListing],
    installer_present: bool,
    selected_generation: Option<&str>,
) -> RouteDecision {
    let parsed_marker = match marker_text {
        Some(text) => InstallCompleteMarker::parse(text),
        None => Err(MarkerError::MissingHeader),
    };
    let marker_valid = parsed_marker
        .as_ref()
        .ok()
        .filter(|marker| marker_is_bound(marker, generations))
        .cloned();
    let current = parse_current_pointer(current_text);
    let selected = selected_value(selected_generation);

    if selected.as_deref() == Some(INSTALLER_GENERATION) {
        if installer_present {
            return RouteDecision::ExplicitInstallerReentry;
        }
        let fallback = match marker_valid {
            Some(marker) => TornFallback::ConfiguredBoot { generation: marker.generation },
            None => TornFallback::LegacyBoot,
        };
        return RouteDecision::TornState { reason: TornReason::InstallerMissing, fallback };
    }

    if !installer_present {
        return route_without_installer(
            parsed_marker,
            &current,
            generations,
            selected.as_deref(),
        );
    }

    if let Some(value) = selected.as_deref() {
        let valid_selected = parse_canonical_generation(value)
            .filter(|number| *number >= 1)
            .map(|number| format!("gen-{number:04}"));
        match valid_selected {
            Some(generation) if configured_in_listing(&generation, generations) => {
                if marker_valid.is_some() {
                    return RouteDecision::ConfiguredBoot { generation };
                }
                return RouteDecision::TornState {
                    reason: TornReason::MarkerInvalid,
                    fallback: TornFallback::StartInstaller,
                };
            }
            Some(_) => {
                let fallback = match marker_valid {
                    Some(marker) => TornFallback::ConfiguredBoot { generation: marker.generation },
                    None => TornFallback::StartInstaller,
                };
                return RouteDecision::TornState {
                    reason: TornReason::SelectedGenerationMissing,
                    fallback,
                };
            }
            None => {
                let fallback = match marker_valid {
                    Some(marker) => TornFallback::ConfiguredBoot { generation: marker.generation },
                    None => TornFallback::StartInstaller,
                };
                return RouteDecision::TornState {
                    reason: TornReason::SelectedGenerationInvalid,
                    fallback,
                };
            }
        }
    }

    if let Some(marker) = marker_valid {
        return match current {
            CurrentPointer::Generation(generation) if generation == marker.generation => {
                RouteDecision::ConfiguredBoot { generation: marker.generation }
            }
            CurrentPointer::Missing => RouteDecision::TornState {
                reason: TornReason::CurrentMissing,
                fallback: TornFallback::ConfiguredBoot { generation: marker.generation },
            },
            CurrentPointer::Torn => RouteDecision::TornState {
                reason: TornReason::CurrentPointerTorn,
                fallback: TornFallback::ConfiguredBoot { generation: marker.generation },
            },
            CurrentPointer::Generation(_) => RouteDecision::TornState {
                reason: TornReason::MarkerCurrentMismatch,
                fallback: TornFallback::ConfiguredBoot { generation: marker.generation },
            },
        };
    }

    if marker_text.is_some() {
        return RouteDecision::TornState {
            reason: TornReason::MarkerInvalid,
            fallback: TornFallback::StartInstaller,
        };
    }

    match current {
        CurrentPointer::Missing => RouteDecision::FirstBootInstaller,
        CurrentPointer::Generation(_) => RouteDecision::TornState {
            reason: TornReason::MissingMarkerWithCurrent,
            fallback: TornFallback::StartInstaller,
        },
        CurrentPointer::Torn => RouteDecision::TornState {
            reason: TornReason::CurrentPointerTorn,
            fallback: TornFallback::StartInstaller,
        },
    }
}

/// Selects the boot string's generation override, accepting both the
/// underscore key boot actually exposes and the legacy dotted alias.
pub fn selected_generation_from_env(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    for key in ["r9_generation", "r9.generation"] {
        if let Some(value) = get(key).filter(|value| !value.trim().is_empty()) {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// Whether an explicit selection names the factory installer generation.
pub fn is_installer_selection(selected_generation: Option<&str>) -> bool {
    selected_generation.map(str::trim) == Some(INSTALLER_GENERATION)
}

fn read_text(path: &Path) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(String::new()),
    }
}

fn read_generation_digest(dir: &Path) -> Option<String> {
    if let Some(text) = read_text(&dir.join("digest.blake3")) {
        let digest = text.trim().to_owned();
        if is_digest(&digest) {
            return Some(digest);
        }
    }
    let manifest = read_text(&dir.join("service.manifest"))?;
    let header = manifest.lines().find(|line| line.starts_with("# version="))?;
    header.split_whitespace().find_map(|token| {
        token
            .strip_prefix("digest=")
            .filter(|digest| is_digest(digest))
            .map(ToOwned::to_owned)
    })
}

/// Reads a rooted tree and applies the same routing as [`decide_route`].
pub fn probe_route(root: &Path, selected_generation: Option<&str>) -> RouteDecision {
    let marker = read_text(&root.join(INSTALL_COMPLETE_REL_PATH));
    let current = read_text(&root.join("cfg/r9/current"));
    let gens_dir = root.join("cfg/r9/generations");
    let mut generations = Vec::new();
    if let Ok(entries) = fs::read_dir(&gens_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(number) = parse_canonical_generation(&name) else {
                continue;
            };
            let digest = if number == 0 {
                None
            } else {
                read_generation_digest(&entry.path())
            };
            generations.push(GenerationListing::new(format!("gen-{number:04}"), digest));
        }
    }
    generations.sort_by(|left, right| left.generation.cmp(&right.generation));
    let installer_present = gens_dir
        .join(INSTALLER_GENERATION)
        .join("installer.manifest")
        .is_file();
    decide_route(
        marker.as_deref(),
        current.as_deref(),
        &generations,
        installer_present,
        selected_generation,
    )
}

/// Convenience re-entry check for frontends (wizard/GUI/TUI): explicit
/// selection of `gen-0000` while the installer generation is present.
pub fn reentry_detected(root: &Path, selected_generation: Option<&str>) -> bool {
    matches!(probe_route(root, selected_generation), RouteDecision::ExplicitInstallerReentry)
}
