//! Stage each manifest under `target/`, verify the member list in both directions and
//! bake the archive with the selected writer. Source trees are read-only. The legacy
//! `harvey` source tag selects the local bootstrap tree; `workspace` paths resolve from
//! the repository root.
//!
//! Manifest shape (schema 1):
//!
//! ```toml
//! schema = 1
//! arch = "amd64"
//! image = "example"
//! [[file]]
//! path = "/amd64/bin/rhello"
//! source = "rust"
//! from = "target/std/x86_64/rhello.elf"
//! [[dir]]
//! path = "/proc"
//! ```
//!
//! `IMAGE-DRIFT` reports missing, unlisted or changed members. Rust artifacts also
//! undergo provenance checks. Sources must stay inside their allowed roots, and generated
//! entries must name a registered generator. The manifest emitter's `UNRESOLVED`
//! placeholder deliberately fails validation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::Result;

/// The generator registry.  A `generated` manifest entry names one of
/// these; the engine runs it at bake time and stages its output.  An
/// unknown name (including the emitter's reserved `UNRESOLVED`) is
/// `IMAGE-GENERATOR`, so a typo can never stage a file from nothing.
const GENERATORS: &[&str] = &["authdomain", "ndb-template"];

/// The p9sk1 ticket line's image members: keyfs's key file and the nvram
/// machine key.  Only a `legacy_auth = true` image may carry them (the mesh
/// domain authority is r9's only identity root; `/adm/keys/` as a directory
/// is the mesh tools' key store and stays open).
const LEGACY_AUTH_PATHS: &[&str] = &["/adm/keys", "/adm/nvram"];

/// One image's declarative manifest.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Manifest schema version; only 1 is understood.
    pub schema: u32,
    /// Guest architecture: `arm64` or `amd64`.
    pub arch: String,
    /// The image name (used in error text and the member-list record).
    pub image: String,
    /// The image explicitly opts into the legacy p9sk1 ticket line: the
    /// `authdomain` generator and the `/adm/keys` / `/adm/nvram` members.
    #[serde(default)]
    pub legacy_auth: bool,
    /// The image's files.
    #[serde(default)]
    pub file: Vec<FileEntry>,
    /// The image's bare directories.
    #[serde(default)]
    pub dir: Vec<DirEntry>,
    /// Source directories expanded into the image (D-15: the whole file set).
    #[serde(default)]
    pub tree: Vec<TreeEntry>,
    /// Tier-0 library audit rows (HARN-03: `in_image = false`).
    #[serde(default)]
    pub library: Vec<LibraryEntry>,
}

/// One file entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// Absolute path inside the image (must start with `/`).
    pub path: String,
    /// Where the bytes come from.
    pub source: Source,
    /// Source path: tree-relative for `harvey`, workspace-relative for
    /// `rust`; for `generated` it names the produced artifact
    /// (`authdomain`) or the tree-relative template (`ndb-template`).
    #[serde(default)]
    pub from: Option<String>,
    /// Octal mode string, e.g. `"0755"`.  Required for `harvey` and
    /// `generated` (the source's own mode); optional for `rust`
    /// (default 0755).
    #[serde(default)]
    pub mode: Option<String>,
    /// For `source = "rust"`: the tree-relative Harvey artifact the r9
    /// build stands in for (HARN-05's provenance comparison).
    #[serde(default)]
    pub replaces: Option<String>,
    /// Optional libtest package under `sys/src/libstd_r9/`. Without `test`, the Rust
    /// program is an example.
    #[serde(default)]
    pub test: Option<String>,
    /// For `source = "generated"`: the registered generator name.
    #[serde(default)]
    pub generator: Option<String>,
    /// For `generator = "ndb-template"`: where `from` and `seam` resolve —
    /// `harvey` (the resolved tree, the default) or `workspace` (one r9
    /// repository file).
    #[serde(default)]
    pub template_source: Option<Source>,
    /// For `generator = "ndb-template"`: the template tokens to
    /// substitute.  A token the list omits is left in the output and
    /// fails the bake (`@AUTHDOM@` and the netaddr seam keys are the
    /// value sources).
    #[serde(default)]
    pub tokens: Option<Vec<String>>,
    /// For `generator = "ndb-template"`: the tree-relative seam file the
    /// token values are read from (the netaddr seam, D-16).
    #[serde(default)]
    pub seam: Option<String>,
    /// For `generator = "ndb-template"`: rows appended after the
    /// substitution (the auth image's `tcp=ticket` service row).
    #[serde(default)]
    pub append: Option<String>,
    /// For `generator = "ndb-template"`: line literals removed before
    /// the substitution (mkimage §11e2's `sed "/authdom=@AUTHDOM@/d"`:
    /// the services image carries no auth domain, so the auth row is
    /// stripped; the strip is asserted both ways — a literal that
    /// matches no line is an error, so a template drift cannot silently
    /// keep the row).
    #[serde(default)]
    pub strip: Option<Vec<String>>,
}

/// One `[[tree]]` entry: a source directory expanded to every file under it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeEntry {
    /// Absolute path inside the image (the directory files land under).
    pub path: String,
    /// Where the directory comes from: `harvey` (the resolved tree, the
    /// default) or `workspace` (r9's own tree).
    #[serde(default)]
    pub source: Option<Source>,
    /// Tree- or workspace-relative source directory.
    pub from: String,
    /// Members file beside the manifest: `f <relpath> <size> <sha256> <mode>`.
    pub members: String,
}

/// One `[[library]]` entry (HARN-03's tier-0 library audit table).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryEntry {
    /// The bare library name (`libc`, `libbio`, …).
    pub name: String,
    /// Tree-relative `.a` path.
    pub from: String,
    /// Optional archive provenance. When present, it must be `harvey`.
    #[serde(default)]
    pub source: Option<Source>,
    /// Always false in schema 1: library rows are audit-only.
    pub in_image: bool,
}

/// Manifest source kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// A tree-relative file from the bootstrap supply.
    Harvey,
    /// An r9 Rust build artifact (workspace-relative `from`, HARN-05).
    Rust,
    /// A file produced by a registered generator.
    Generated,
    /// A single workspace-relative repository file.
    Workspace,
    /// Not a file source: a `[[tree]]` table expands a directory.
    Tree,
}

/// One bare directory entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirEntry {
    /// Absolute path inside the image (must start with `/`).
    pub path: String,
}

/// One member of a staged image, as the D-29 member list records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Path relative to the image root (no leading `/`).
    pub path: String,
    /// `true` for a directory.
    pub is_dir: bool,
    /// Permission bits (octal value, e.g. `0o775`).
    pub mode: u32,
    /// File size in bytes (`None` for a directory).
    pub size: Option<u64>,
    /// Lowercase hex sha256 (`None` for a directory; the literal `opaque`
    /// for a reference-bake entry compared by path, size and mode only).
    pub sha256: Option<String>,
}

impl Member {
    /// The one-line member-list record:
    /// `<path> file <mode> <size> <sha256>` or `<path> dir <mode> - -`.
    /// Mode prints as octal without zero padding (`stat %a`'s shape), so a
    /// shell-produced reference list is byte-comparable.
    pub fn line(&self) -> String {
        let mode = format!("{:o}", self.mode);
        match (self.is_dir, self.size, &self.sha256) {
            (true, _, _) => format!("{} dir {mode} - -", self.path),
            (false, size, sha) => format!(
                "{} file {mode} {} {}",
                self.path,
                size.unwrap_or(0),
                sha.as_deref().unwrap_or("-")
            ),
        }
    }
}

/// What one assembled image is: its staging tree, baked `.paq`, member
/// list and digest.
#[derive(Debug, Clone)]
pub struct Assembled {
    /// The image's arch (`arm64` / `amd64`).
    pub arch: String,
    /// The image name.
    pub image: String,
    /// The staging tree (the archive builder's exact input).
    pub stage_dir: PathBuf,
    /// The baked `.paq`.
    pub paq: PathBuf,
    /// The member list written beside the `.paq`.
    pub members_path: PathBuf,
    /// The sorted member list (D-29).
    pub members: Vec<Member>,
    /// The baked `.paq`'s sha256 (per-bake: the builder embeds a time field).
    pub sha256: String,
    /// The image paths (without the leading `/`) of the `rust` and
    /// `workspace` entries: r9-owned members the Harvey reference bake
    /// cannot have, so the reference comparison reports them instead of
    /// differing over them.
    pub r9_members: Vec<String>,
}

/// A manifest emitted from a reference member list.
#[derive(Debug, Clone)]
pub struct Emitted {
    /// The TOML text (`schema = 1`, arch, image, entries).
    pub text: String,
    /// The reference paths no tree file could satisfy (each emitted as a
    /// `generator = "UNRESOLVED"` entry, which `parse_manifest` rejects).
    pub unresolved: Vec<String>,
}

/// Parse and validate a manifest (schema 1).
///
/// Rejects, with a named error: unknown keys (every table is
/// `deny_unknown_fields`), a schema other than 1, an unknown arch, an
/// image path that does not start with `/` or names a `..`/`.` component,
/// a source path that is absolute or names a `..`/`.` component, a
/// malformed octal mode, duplicate image paths, a source kind missing its
/// required fields, a library row claiming `in_image = true`, and an
/// unknown or `UNRESOLVED` generator (`IMAGE-GENERATOR`).
pub fn parse_manifest(text: &str) -> Result<Manifest> {
    let manifest: Manifest = toml::from_str(text).map_err(|e| -> crate::DynError {
        format!("image manifest: {e}").into()
    })?;
    validate(&manifest)?;
    Ok(manifest)
}

/// Validate a parsed or programmatically constructed manifest.
pub fn validate(manifest: &Manifest) -> Result<()> {
    validate_image_name(&manifest.image)?;
    if manifest.schema != 1 {
        return Err(format!(
            "image manifest for \"{}\": schema = {} is not understood — only schema = 1 exists",
            manifest.image, manifest.schema
        )
        .into());
    }
    match manifest.arch.as_str() {
        "arm64" | "amd64" | "riscv64" => {}
        other => {
            return Err(format!(
                "image manifest for \"{}\": arch = {other:?} is not one of \"arm64\", \"amd64\", \"riscv64\"",
                manifest.image
            )
            .into())
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for file in &manifest.file {
        validate_image_path(&file.path, &manifest.image, "[[file]] path")?;
        if !seen.insert(&file.path) {
            return Err(format!(
                "image manifest for \"{}\": duplicate image path {} (one entry per member)",
                manifest.image, file.path
            )
            .into());
        }
        validate_file_entry(file, &manifest.image)?;
    }
    for dir in &manifest.dir {
        validate_image_path(&dir.path, &manifest.image, "[[dir]] path")?;
        if !seen.insert(&dir.path) {
            return Err(format!(
                "image manifest for \"{}\": duplicate image path {} (one entry per member)",
                manifest.image, dir.path
            )
            .into());
        }
    }
    for tree in &manifest.tree {
        validate_image_path(&tree.path, &manifest.image, "[[tree]] path")?;
        if !seen.insert(&tree.path) {
            return Err(format!(
                "image manifest for \"{}\": duplicate image path {} ([[tree]] and another entry \
                 claim it)",
                manifest.image, tree.path
            )
            .into());
        }
        validate_relative(
            &tree.from,
            &manifest.image,
            &format!("[[tree]] {} `from`", tree.path),
        )?;
        validate_dir_source(
            tree.source,
            &manifest.image,
            &format!("[[tree]] {}", tree.path),
        )?;
        validate_relative(
            &tree.members,
            &manifest.image,
            &format!("[[tree]] {} `members`", tree.path),
        )?;
    }
    for library in &manifest.library {
        if library.name.trim().is_empty() {
            return Err(format!(
                "image manifest for \"{}\": a [[library]] entry has an empty `name`",
                manifest.image
            )
            .into());
        }
        validate_relative(
            &library.from,
            &manifest.image,
            &format!("[[library]] {} `from`", library.name),
        )?;
        if library.in_image {
            return Err(format!(
                "image manifest for \"{}\": [[library]] {} sets in_image = true but carries no \
                 image path — libraries are an audit table (HARN-03), and image members are \
                 [[file]] entries",
                manifest.image, library.name
            )
            .into());
        }
    }
    validate_legacy_auth(manifest)
}

/// The ticket line is fenced: an `authdomain` entry or a `/adm/keys` /
/// `/adm/nvram` member needs `legacy_auth = true` (`IMAGE-LEGACY-AUTH`).
fn validate_legacy_auth(manifest: &Manifest) -> Result<()> {
    if manifest.legacy_auth {
        return Ok(());
    }
    for file in &manifest.file {
        let generated = file.generator.as_deref() == Some("authdomain");
        if generated || LEGACY_AUTH_PATHS.contains(&file.path.as_str()) {
            return Err(format!(
                "IMAGE-LEGACY-AUTH: image manifest for \"{}\": entry {} belongs to the legacy \
                 p9sk1 ticket line ({}); the mesh domain authority is the only identity root, so \
                 only a manifest that sets legacy_auth = true may carry it",
                manifest.image,
                file.path,
                if generated { "generator = \"authdomain\"" } else { "keyfs/nvram key material" }
            )
            .into());
        }
    }
    Ok(())
}

/// Per-source validation: each kind's required fields, absent fields it
/// must not carry, and the generator registry (`IMAGE-GENERATOR`).
fn validate_file_entry(file: &FileEntry, image: &str) -> Result<()> {
    if file.template_source.is_some()
        && !(file.source == Source::Generated
            && file.generator.as_deref() == Some("ndb-template"))
    {
        return Err(format!(
            "image manifest for \"{image}\": entry {} carries `template_source` but is not a \
             generator = \"ndb-template\" entry",
            file.path
        )
        .into());
    }
    match file.source {
        Source::Harvey => {
            let from = require_field(file, image, "from")?;
            validate_relative(from, image, &format!("entry {} `from`", file.path))?;
            if file.mode.is_none() {
                return Err(format!(
                    "image manifest for \"{image}\": entry {} source = \"harvey\" requires `mode` \
                     (the staged binary's own octal mode, e.g. \"0775\")",
                    file.path
                )
                .into());
            }
            reject_field(file, image, file.generator.as_deref(), "generator", "harvey")?;
            reject_field(file, image, file.replaces.as_deref(), "replaces", "harvey")?;
            reject_field(file, image, file.test.as_deref(), "test", "harvey")?;
            reject_generator_fields(file, image, "harvey")?;
        }
        Source::Rust => {
            let from = require_field(file, image, "from")?;
            validate_relative(from, image, &format!("entry {} `from`", file.path))?;
            // Without `replaces`, provenance checks require a new std artifact at an
            // unoccupied path.
            if let Some(replaces) = file.replaces.as_deref() {
                validate_relative(replaces, image, &format!("entry {} `replaces`", file.path))?;
            }
            // `test` names a package's directory under the std's own: one
            // name, with nothing of a path in it.
            if let Some(test) = file.test.as_deref()
                && (test.contains(['/', '\\']) || test == "." || test == "..")
            {
                return Err(format!(
                    "image manifest for \"{image}\": entry {} `test` = {test:?} is not a \
                     package's directory under sys/src/libstd_r9 (one name, as `tests`)",
                    file.path
                )
                .into());
            }
            reject_field(file, image, file.generator.as_deref(), "generator", "rust")?;
            reject_generator_fields(file, image, "rust")?;
        }
        Source::Workspace => {
            let from = require_field(file, image, "from")?;
            validate_relative(from, image, &format!("entry {} `from`", file.path))?;
            // One repository file, a new member: it cannot stand in for a
            // Harvey artifact and carries no generator or test-target fields.
            reject_field(file, image, file.replaces.as_deref(), "replaces", "workspace")?;
            reject_field(file, image, file.test.as_deref(), "test", "workspace")?;
            reject_field(file, image, file.generator.as_deref(), "generator", "workspace")?;
            reject_generator_fields(file, image, "workspace")?;
        }
        Source::Generated => {
            let generator = require_field(file, image, "generator")?;
            known_generator(generator, image, &file.path)?;
            if file.replaces.is_some() {
                return Err(format!(
                    "image manifest for \"{image}\": entry {} source = \"generated\" must not \
                     carry `replaces`",
                    file.path
                )
                .into());
            }
            reject_field(file, image, file.test.as_deref(), "test", "generated")?;
            match generator {
                "authdomain" => {
                    let from = require_field(file, image, "from")?;
                    validate_relative(
                        from,
                        image,
                        &format!("entry {} `from` (the produced artifact)", file.path),
                    )?;
                    if file.tokens.is_some() || file.seam.is_some() || file.append.is_some()
                        || file.strip.is_some()
                    {
                        return Err(format!(
                            "image manifest for \"{image}\": entry {} generator = \"authdomain\" \
                             must not carry `tokens`, `seam`, `append` or `strip` (it stages one \
                             produced artifact, named by `from`)",
                            file.path
                        )
                        .into());
                    }
                }
                "ndb-template" => {
                    let from = require_field(file, image, "from")?;
                    validate_relative(
                        from,
                        image,
                        &format!("entry {} `from` (the template)", file.path),
                    )?;
                    validate_dir_source(
                        file.template_source,
                        image,
                        &format!("entry {} `template_source`", file.path),
                    )?;
                    let seam = require_field(file, image, "seam")?;
                    validate_relative(
                        seam,
                        image,
                        &format!("entry {} `seam` (the substitution values)", file.path),
                    )?;
                    let tokens = file.tokens.as_deref().unwrap_or(&[]);
                    if tokens.is_empty() {
                        return Err(format!(
                            "image manifest for \"{image}\": entry {} generator = \
                             \"ndb-template\" requires a non-empty `tokens` list (the tokens it \
                             substitutes)",
                            file.path
                        )
                        .into());
                    }
                    if tokens.iter().any(|token| token.trim().is_empty()) {
                        return Err(format!(
                            "image manifest for \"{image}\": entry {} `tokens` carries an empty \
                             token",
                            file.path
                        )
                        .into());
                    }
                    if let Some(strip) = &file.strip {
                        if strip.is_empty() || strip.iter().any(|literal| literal.trim().is_empty())
                        {
                            return Err(format!(
                                "image manifest for \"{image}\": entry {} `strip` must be a \
                                 non-empty list of non-empty line literals",
                                file.path
                            )
                            .into());
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "IMAGE-GENERATOR: image \"{image}\" entry {} names generator {other:?}, \
                         which has no validation rule",
                        file.path
                    )
                    .into())
                }
            }
            if file.mode.is_none() {
                return Err(format!(
                    "image manifest for \"{image}\": entry {} source = \"generated\" requires \
                     `mode` (the produced file's octal mode, e.g. \"0600\")",
                    file.path
                )
                .into());
            }
        }
        Source::Tree => {
            return Err(format!(
                "image manifest for \"{image}\": entry {} names source = \"tree\"; a [[tree]] \
                 table expands a directory, use that instead",
                file.path
            )
            .into())
        }
    }
    if let Some(mode) = &file.mode {
        parse_mode(mode, image, &file.path)?;
    }
    Ok(())
}

/// A generator-only field a plain source kind must not carry.
fn reject_generator_fields(file: &FileEntry, image: &str, source: &str) -> Result<()> {
    for (present, field) in [
        (file.tokens.is_some(), "tokens"),
        (file.seam.is_some(), "seam"),
        (file.append.is_some(), "append"),
        (file.strip.is_some(), "strip"),
    ] {
        if present {
            return Err(format!(
                "image manifest for \"{image}\": entry {} source = \"{source}\" must not carry \
                 `{field}` (a generator field)",
                file.path
            )
            .into());
        }
    }
    Ok(())
}

/// A required per-source field.
fn require_field<'a>(file: &'a FileEntry, image: &str, field: &str) -> Result<&'a str> {
    file_from(file, field).ok_or_else(|| -> crate::DynError {
        format!(
            "image manifest for \"{image}\": entry {} source = {:?} requires `{field}`",
            file.path, file.source
        )
        .into()
    })
}

fn file_from<'a>(file: &'a FileEntry, field: &str) -> Option<&'a str> {
    let value = match field {
        "from" => file.from.as_deref(),
        "replaces" => file.replaces.as_deref(),
        "generator" => file.generator.as_deref(),
        "seam" => file.seam.as_deref(),
        "test" => file.test.as_deref(),
        _ => None,
    };
    value.filter(|v| !v.is_empty())
}

/// A field a source kind must not carry (a stale key is a manifest defect,
/// never silently ignored).
fn reject_field(
    file: &FileEntry,
    image: &str,
    value: Option<&str>,
    field: &str,
    source: &str,
) -> Result<()> {
    match value {
        Some(value) => Err(format!(
            "image manifest for \"{image}\": entry {} source = \"{source}\" must not carry \
             `{field}` = {value:?}",
            file.path
        )
        .into()),
        None => Ok(()),
    }
}

/// The generator registry check (`IMAGE-GENERATOR`): `UNRESOLVED` is the
/// emitter's reserved "no tree file matched" marker and is always rejected;
/// every other name must be registered.
fn known_generator(name: &str, image: &str, path: &str) -> Result<()> {
    if name == "UNRESOLVED" {
        return Err(format!(
            "IMAGE-GENERATOR: image \"{image}\" entry {path} names generator \"UNRESOLVED\" — the \
             manifest emitter writes that marker for a reference file it could not match to the \
             tree; resolve it before the image can be assembled"
        )
        .into());
    }
    if !GENERATORS.contains(&name) {
        return Err(format!(
            "IMAGE-GENERATOR: image \"{image}\" entry {path} names unknown generator {name:?} — \
             the registered generators are {}",
            GENERATORS.join(", ")
        )
        .into());
    }
    Ok(())
}

/// An image path is absolute inside the image and carries no `.` or `..`
/// component (T-01-27: a manifest cannot escape the staging root).
/// Require an image name to be one normal path component.
///
/// The name is joined into `<name>.stage`, `<name>.paq`, `<name>.members`,
/// `<name>.creds` and `<name>.authdom*` under `target/images/<arch>/`, and
/// the stage directory is passed to `fs::remove_dir_all`. A name carrying a
/// separator or a `.`/`..` component would therefore escape the staging root
/// and could delete an unrelated directory (CR-01), so it is refused before
/// any path is built.
pub fn validate_image_name(name: &str) -> Result<()> {
    let mut components = Path::new(name).components();
    let one_normal = matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none();
    // `Path::components` drops a trailing separator, so `foo/` still yields
    // one Normal component; reject the separator explicitly as well.
    if one_normal && !name.contains('/') && !name.contains('\\') {
        return Ok(());
    }
    Err(format!(
        "image name {name:?} is not a single normal path component — it is joined into \
         <name>.stage/.paq/.members/.creds/.authdom under target/images/<arch>/, so `/`, `\\`, \
         `.` and `..` are refused"
    )
    .into())
}

fn validate_image_path(path: &str, image: &str, what: &str) -> Result<()> {
    let mut components = Path::new(path).components();
    if !matches!(components.next(), Some(Component::RootDir)) {
        return Err(format!(
            "image manifest for \"{image}\": {what} {path:?} must start with `/` (an absolute \
             path inside the image)"
        )
        .into());
    }
    let mut normals = 0usize;
    for component in components {
        match component {
            Component::Normal(_) => normals += 1,
            _ => {
                return Err(format!(
                    "image manifest for \"{image}\": {what} {path:?} carries a `.` or `..` \
                     component — image paths are normal components only"
                )
                .into())
            }
        }
    }
    if normals == 0 {
        return Err(format!(
            "image manifest for \"{image}\": {what} {path:?} names the image root — name a path \
             inside it (e.g. \"/init\")"
        )
        .into());
    }
    Ok(())
}

/// A source path is relative: no root, no `.`/`..`, no empty path.
fn validate_relative(from: &str, image: &str, what: &str) -> Result<()> {
    let components: Vec<Component> = Path::new(from).components().collect();
    if components.is_empty() {
        return Err(format!(
            "image manifest for \"{image}\": {what} is an empty path — name the source file"
        )
        .into());
    }
    for component in components {
        match component {
            Component::Normal(_) => {}
            _ => {
                return Err(format!(
                    "image manifest for \"{image}\": {what} = {from:?} is not a plain \
                     tree-relative path (absolute or `.`/`..` components are rejected)"
                )
                .into())
            }
        }
    }
    Ok(())
}

/// Directory entries can read from the bootstrap tree or the workspace.
fn validate_dir_source(source: Option<Source>, image: &str, what: &str) -> Result<()> {
    match source.unwrap_or(Source::Harvey) {
        Source::Harvey | Source::Workspace => Ok(()),
        other => Err(format!(
            "image manifest for \"{image}\": {what} source = {other:?} is not one of \
             \"harvey\", \"workspace\""
        )
        .into()),
    }
}

/// Tree-relative files, directories, ndb templates and library audit rows require the
/// bootstrap tree. Workspace-only images can skip resolving it.
pub fn uses_harvey_tree(manifest: &Manifest) -> bool {
    let harvey = |source: Option<Source>| source.unwrap_or(Source::Harvey) == Source::Harvey;
    manifest.file.iter().any(|file| match file.source {
        Source::Harvey => true,
        Source::Generated => {
            file.generator.as_deref() == Some("ndb-template") && harvey(file.template_source)
        }
        _ => false,
    }) || manifest.tree.iter().any(|tree| harvey(tree.source))
        || !manifest.library.is_empty()
}

/// Parse an octal mode string.
fn parse_mode(mode: &str, image: &str, path: &str) -> Result<u32> {
    match u32::from_str_radix(mode, 8) {
        Ok(bits) if bits <= 0o7777 => Ok(bits),
        _ => Err(format!(
            "image manifest for \"{image}\": entry {path} mode = {mode:?} is not an octal mode \
             (e.g. \"0755\")"
        )
        .into()),
    }
}

/// One parsed `[[tree]]` members-file line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TreeMember {
    rel: String,
    size: u64,
    sha256: String,
    mode: u32,
}

/// Parse a `[[tree]]` members file: one `f <relpath> <size> <sha256> <mode>`
/// line per file, blank lines and `#` comments allowed.  A malformed line is
/// a named error — a members file that half-parses is never trusted.
fn parse_tree_members(text: &str, image: &str, path: &Path) -> Result<Vec<TreeMember>> {
    let mut members = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() != 5 || fields[0] != "f" {
            return Err(format!(
                "image manifest for \"{image}\": members file {} line {} is not \
                 `f <relpath> <size> <sha256> <mode>`: {line:?}",
                path.display(),
                index + 1
            )
            .into());
        }
        let rel = fields[1].to_string();
        validate_relative(&rel, image, &format!("members file {} entry", path.display()))?;
        let size = fields[2].parse::<u64>().map_err(|_| -> crate::DynError {
            format!(
                "image manifest for \"{image}\": members file {} line {} size {:?} is not a \
                 byte count",
                path.display(),
                index + 1,
                fields[2]
            )
            .into()
        })?;
        let mode = u32::from_str_radix(fields[4], 8).map_err(|_| -> crate::DynError {
            format!(
                "image manifest for \"{image}\": members file {} line {} mode {:?} is not octal",
                path.display(),
                index + 1,
                fields[4]
            )
            .into()
        })?;
        members.push(TreeMember { rel, size, sha256: fields[3].to_string(), mode });
    }
    Ok(members)
}

/// Stage `manifest` from `tree` (and, for `rust` and `workspace` entries,
/// `workspace`) into `stage_dir`.
///
/// `stage_dir` is recreated from scratch on every call.  Each `harvey`
/// entry is copied from `<tree>/<from>`, each `rust`/`workspace` entry from
/// `<workspace>/<from>`, each `dir` entry created, and each `[[tree]]`
/// source directory expanded to every file under it (the members file
/// supplies the mode a listed file must carry).  A missing source is
/// `IMAGE-DRIFT missing` naming the image, the image path and the source;
/// a symlink resolving outside its allowed root is `IMAGE-PATH`
/// (T-01-27/T-01-38); an unregistered generator is `IMAGE-GENERATOR`.
/// Nothing under `tree` is ever opened for writing.
pub fn stage_full(
    manifest: &Manifest,
    manifest_dir: &Path,
    tree: &Path,
    workspace: &Path,
    stage_dir: &Path,
) -> Result<()> {
    stage_full_with(manifest, manifest_dir, Some(tree), workspace, stage_dir, None)
}

/// [`stage_full`] with the per-bake generator state: `generated` carries
/// the authdomain directory and token when the bake ran the generator,
/// and the `ndb-template` substitution reads it (plus the tree's seam).
/// `tree` is `None` for a manifest with no Harvey sources (RETIRE-04):
/// every input then resolves in the workspace.
fn stage_full_with(
    manifest: &Manifest,
    manifest_dir: &Path,
    tree: Option<&Path>,
    workspace: &Path,
    stage_dir: &Path,
    generated: Option<&GeneratedBake>,
) -> Result<()> {
    let canonical_tree = match tree {
        Some(tree) => Some(tree.canonicalize().map_err(|e| -> crate::DynError {
            format!(
                "image manifest for \"{}\": Harvey tree {}: {e}",
                manifest.image,
                tree.display()
            )
            .into()
        })?),
        None => None,
    };
    let canonical_workspace = workspace.canonicalize().map_err(|e| -> crate::DynError {
        format!(
            "image manifest for \"{}\": workspace {}: {e}",
            manifest.image,
            workspace.display()
        )
        .into()
    })?;
    if stage_dir.exists() {
        fs::remove_dir_all(stage_dir)?;
    }
    fs::create_dir_all(stage_dir)?;
    for dir in &manifest.dir {
        fs::create_dir_all(stage_dir.join(image_rel(&dir.path)))?;
    }
    for file in &manifest.file {
        let dest = stage_dir.join(image_rel(&file.path));
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        match file.source {
            Source::Harvey => {
                let from = file.from.as_deref().unwrap_or_default();
                let tree = tree.ok_or_else(|| -> crate::DynError {
                    format!(
                        "image manifest for \"{}\": entry {} source = \"harvey\" needs a Harvey \
                         tree, and this manifest resolves none",
                        manifest.image, file.path
                    )
                    .into()
                })?;
                let canonical_tree = canonical_tree.as_deref().expect("a Harvey tree canonicalizes");
                let src = tree.join(from);
                if !src.is_file() {
                    return Err(missing_error(manifest, file, from, &src));
                }
                let canonical_src = src.canonicalize().map_err(|e| -> crate::DynError {
                    format!(
                        "image manifest for \"{}\": source {}: {e}",
                        manifest.image,
                        src.display()
                    )
                    .into()
                })?;
                if !canonical_src.starts_with(canonical_tree) {
                    return Err(format!(
                        "IMAGE-PATH: image \"{}\" entry {} source {} is a symlink resolving to {} \
                         outside the Harvey tree {} — a manifest source cannot escape the tree",
                        manifest.image,
                        file.path,
                        from,
                        canonical_src.display(),
                        canonical_tree.display()
                    )
                    .into());
                }
                copy_with_mode(
                    &canonical_src,
                    &dest,
                    parse_mode(file.mode.as_deref().unwrap_or("0755"), &manifest.image, &file.path)?,
                )?;
            }
            Source::Rust => {
                let from = file.from.as_deref().unwrap_or_default();
                let src = workspace.join(from);
                if !src.is_file() {
                    return Err(missing_error(manifest, file, from, &src));
                }
                let canonical_src = src.canonicalize().map_err(|e| -> crate::DynError {
                    format!(
                        "image manifest for \"{}\": source {}: {e}",
                        manifest.image,
                        src.display()
                    )
                    .into()
                })?;
                if !canonical_src.starts_with(&canonical_workspace) {
                    return Err(format!(
                        "IMAGE-PATH: image \"{}\" entry {} source {} is a symlink resolving to {} \
                         outside the workspace {} — a rust artifact must live in r9's workspace",
                        manifest.image,
                        file.path,
                        from,
                        canonical_src.display(),
                        canonical_workspace.display()
                    )
                    .into());
                }
                copy_stripped_with_mode(
                    &canonical_src,
                    &dest,
                    parse_mode(file.mode.as_deref().unwrap_or("0755"), &manifest.image, &file.path)?,
                )?;
            }
            Source::Workspace => {
                let from = file.from.as_deref().unwrap_or_default();
                let src = workspace.join(from);
                if !src.is_file() {
                    return Err(missing_error(manifest, file, from, &src));
                }
                let canonical_src = src.canonicalize().map_err(|e| -> crate::DynError {
                    format!(
                        "image manifest for \"{}\": source {}: {e}",
                        manifest.image,
                        src.display()
                    )
                    .into()
                })?;
                if !canonical_src.starts_with(&canonical_workspace) {
                    return Err(format!(
                        "IMAGE-PATH: image \"{}\" entry {} source {} resolves to {} outside the \
                         workspace {} — a workspace file must live in r9's own tree",
                        manifest.image,
                        file.path,
                        from,
                        canonical_src.display(),
                        canonical_workspace.display()
                    )
                    .into());
                }
                copy_with_mode(
                    &canonical_src,
                    &dest,
                    parse_mode(file.mode.as_deref().unwrap_or("0644"), &manifest.image, &file.path)?,
                )?;
            }
            Source::Generated => {
                let generator = file.generator.as_deref().unwrap_or_default();
                let mode = parse_mode(
                    file.mode.as_deref().unwrap_or("0755"),
                    &manifest.image,
                    &file.path,
                )?;
                match generator {
                    "authdomain" => {
                        let bake = generated.ok_or_else(|| -> crate::DynError {
                            format!(
                                "IMAGE-GENERATOR authdomain: image \"{}\" entry {} needs the \
                                 bake-time authdomain run, and this staging pass carries none",
                                manifest.image, file.path
                            )
                            .into()
                        })?;
                        let dir = bake.authdomain_dir.as_ref().ok_or_else(|| -> crate::DynError {
                            format!(
                                "IMAGE-GENERATOR authdomain: image \"{}\" entry {} names the \
                                 generator but no domain directory was produced",
                                manifest.image, file.path
                            )
                            .into()
                        })?;
                        let member = file.from.as_deref().unwrap_or_default();
                        let src = dir.join(member);
                        if !src.is_file() {
                            return Err(format!(
                                "IMAGE-GENERATOR authdomain: image \"{}\" entry {} names produced \
                                 artifact {member:?}, which the generator did not emit in {}",
                                manifest.image,
                                file.path,
                                dir.display()
                            )
                            .into());
                        }
                        copy_with_mode(&src, &dest, mode)?;
                    }
                    "ndb-template" => {
                        let from = file.from.as_deref().unwrap_or_default();
                        let base = match file.template_source.unwrap_or(Source::Harvey) {
                            Source::Harvey => tree.ok_or_else(|| -> crate::DynError {
                                format!(
                                    "IMAGE-GENERATOR ndb-template: image \"{}\" entry {} reads a \
                                     Harvey template, and this manifest resolves no Harvey tree",
                                    manifest.image, file.path
                                )
                                .into()
                            })?,
                            Source::Workspace => workspace,
                            _ => unreachable!("validate_file_entry rejects other template sources"),
                        };
                        let template_path = base.join(from);
                        let template = fs::read_to_string(&template_path).map_err(
                            |e| -> crate::DynError {
                                format!(
                                    "IMAGE-GENERATOR ndb-template: image \"{}\" entry {} template \
                                     {}: {e}",
                                    manifest.image,
                                    file.path,
                                    template_path.display()
                                )
                                .into()
                            },
                        )?;
                        let seam_path = base.join(file.seam.as_deref().unwrap_or_default());
                        let seam = read_seam(&seam_path, &manifest.image, &file.path)?;
                        let template = strip_lines(
                            &template,
                            file.strip.as_deref().unwrap_or(&[]),
                            &manifest.image,
                            &file.path,
                        )?;
                        let tokens = file.tokens.as_deref().unwrap_or(&[]);
                        let authdom = generated.and_then(|bake| bake.authdom.as_deref());
                        let mut output = substitute_template(
                            &template,
                            tokens,
                            &seam,
                            authdom,
                            &manifest.image,
                            &file.path,
                        )?;
                        if let Some(append) = &file.append {
                            if !output.ends_with('\n') {
                                output.push('\n');
                            }
                            output.push_str(append.trim_end_matches('\n'));
                            output.push('\n');
                        }
                        fs::write(&dest, output)?;
                        fs::set_permissions(&dest, fs::Permissions::from_mode(mode))?;
                    }
                    other => {
                        return Err(format!(
                            "IMAGE-GENERATOR: image \"{}\" entry {} names generator {other:?}, \
                             which has no staging rule",
                            manifest.image, file.path
                        )
                        .into())
                    }
                }
            }
            Source::Tree => {
                return Err(format!(
                    "image manifest for \"{}\": entry {} names source = \"tree\"; use a [[tree]] \
                     table",
                    manifest.image, file.path
                )
                .into())
            }
        }
    }
    for tree_entry in &manifest.tree {
        let members_path = manifest_dir.join(&tree_entry.members);
        let text = fs::read_to_string(&members_path).map_err(|e| -> crate::DynError {
            format!(
                "image manifest for \"{}\": [[tree]] {} members file {}: {e}",
                manifest.image,
                tree_entry.path,
                members_path.display()
            )
            .into()
        })?;
        let members = parse_tree_members(&text, &manifest.image, &members_path)?;
        let by_rel: HashMap<&str, &TreeMember> =
            members.iter().map(|member| (member.rel.as_str(), member)).collect();
        let (base, canonical_base, where_) = match tree_entry.source.unwrap_or(Source::Harvey) {
            Source::Harvey => {
                let tree = tree.ok_or_else(|| -> crate::DynError {
                    format!(
                        "image manifest for \"{}\": [[tree]] {} reads the Harvey tree, and this \
                         manifest resolves none",
                        manifest.image, tree_entry.path
                    )
                    .into()
                })?;
                (tree, canonical_tree.as_deref().expect("a Harvey tree canonicalizes"), "the Harvey tree")
            }
            Source::Workspace => (workspace, canonical_workspace.as_path(), "the workspace"),
            _ => unreachable!("validate rejects other tree sources"),
        };
        let src_root = base.join(&tree_entry.from);
        if !src_root.is_dir() {
            return Err(format!(
                "IMAGE-DRIFT missing: image \"{}\" [[tree]] {} source {} is not a directory in \
                 {where_} ({})",
                manifest.image,
                tree_entry.path,
                tree_entry.from,
                src_root.display()
            )
            .into());
        }
        let canonical_root = src_root.canonicalize().map_err(|e| -> crate::DynError {
            format!(
                "image manifest for \"{}\": [[tree]] {} source {}: {e}",
                manifest.image,
                tree_entry.path,
                tree_entry.from
            )
            .into()
        })?;
        if !canonical_root.starts_with(canonical_base) {
            return Err(format!(
                "IMAGE-PATH: image \"{}\" [[tree]] {} source {} resolves to {} outside {where_} {}",
                manifest.image,
                tree_entry.path,
                tree_entry.from,
                canonical_root.display(),
                canonical_base.display()
            )
            .into());
        }
        let image_root = stage_dir.join(image_rel(&tree_entry.path));
        fs::create_dir_all(&image_root)?;
        let mut files = Vec::new();
        walk_files(&canonical_root, &mut files)?;
        for src in files {
            let rel = src
                .strip_prefix(&canonical_root)
                .map_err(|e| -> crate::DynError { format!("tree member {}: {e}", src.display()).into() })?
                .to_string_lossy()
                .into_owned();
            let canonical_src = src.canonicalize().map_err(|e| -> crate::DynError {
                format!("tree member {}: {e}", src.display()).into()
            })?;
            if !canonical_src.starts_with(canonical_base) {
                return Err(format!(
                    "IMAGE-PATH: image \"{}\" [[tree]] {} member {} is a symlink resolving to {} \
                     outside {where_} {}",
                    manifest.image,
                    tree_entry.path,
                    rel,
                    canonical_src.display(),
                    canonical_base.display()
                )
                .into());
            }
            let dest = image_root.join(&rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let mode = match by_rel.get(rel.as_str()) {
                Some(member) => member.mode,
                None => fs::metadata(&canonical_src)?.permissions().mode() & 0o7777,
            };
            copy_with_mode(&canonical_src, &dest, mode)?;
        }
    }
    normalize_stage_dirs(stage_dir)?;
    Ok(())
}

fn normalize_stage_dirs(dir: &Path) -> Result<()> {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755))?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            normalize_stage_dirs(&entry.path())?;
        }
    }
    Ok(())
}

/// Stage with a single root for tree sources, the workspace and the manifest directory.
pub fn stage(manifest: &Manifest, tree: &Path, stage_dir: &Path) -> Result<()> {
    stage_full(manifest, tree, tree, tree, stage_dir)
}

/// The `IMAGE-DRIFT missing` error for a declared source that is absent.
fn missing_error(manifest: &Manifest, file: &FileEntry, from: &str, src: &Path) -> crate::DynError {
    format!(
        "IMAGE-DRIFT missing: image \"{}\" entry {} source {} is absent at {} — the manifest \
         declares a member the image cannot stage",
        manifest.image,
        file.path,
        from,
        src.display()
    )
    .into()
}

/// Copy `src` to `dest` and set `dest`'s permission bits.
fn copy_with_mode(src: &Path, dest: &Path, mode: u32) -> Result<()> {
    fs::copy(src, dest)?;
    fs::set_permissions(dest, fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// Stage a `rust` member without its symbol table: the host ELF under
/// `target/std/` keeps the symbols `cargo xtask symbolize` reads, and the
/// image (bounded by the kernel's boot-module stash) carries code only.
fn copy_stripped_with_mode(src: &Path, dest: &Path, mode: u32) -> Result<()> {
    let mut magic = [0u8; 4];
    let is_elf = fs::File::open(src)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
        .is_ok()
        && magic == *b"\x7fELF";
    if !is_elf {
        return copy_with_mode(src, dest, mode);
    }
    let objcopy = objcopy();
    let status = Command::new(&objcopy)
        .arg("--strip-all")
        .arg(src)
        .arg(dest)
        .status()
        .map_err(|e| -> crate::DynError {
            format!("cannot run {} to strip {}: {e}", objcopy.display(), src.display()).into()
        })?;
    if !status.success() {
        return Err(format!("{} --strip-all {} failed: {status}", objcopy.display(), src.display())
            .into());
    }
    fs::set_permissions(dest, fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// `$OBJCOPY`, else the toolchain's llvm-tools `llvm-objcopy`, else the
/// one on `PATH`.
fn objcopy() -> PathBuf {
    if let Some(path) = std::env::var_os("OBJCOPY").filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let sysroot = Command::new(rustc)
        .args(["--print", "sysroot"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
    if let Some(rustlib) = sysroot.map(|root| root.join("lib/rustlib")) {
        if let Ok(entries) = fs::read_dir(&rustlib) {
            for entry in entries.flatten() {
                let candidate = entry.path().join("bin/llvm-objcopy");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    PathBuf::from("llvm-objcopy")
}

/// The image path without its leading or trailing `/` (the staging-tree
/// form).
fn image_rel(path: &str) -> String {
    path.trim_matches('/').to_string()
}

/// Join a `[[tree]]` image root and a member's relative path.
fn join_image(base: &str, rel: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.is_empty() { rel.to_string() } else { format!("{base}/{rel}") }
}

/// The xtask output-directory name of an arch (`aarch64` / `x86_64`).
pub fn arch_dir(arch: crate::Arch) -> String {
    arch.to_string().to_lowercase()
}

/// `target/images/<x86_64|aarch64>/<name>.paq` — where the image assembler
/// and the `image:` config scheme place a named image (D-16).  Relative to
/// the workspace, matching the other config-resolved paths.
pub fn image_paq(arch: crate::Arch, name: &str) -> PathBuf {
    PathBuf::from(format!("target/images/{}/{name}.paq", arch_dir(arch)))
}

/// Every file under `root`, recursively (sorted for deterministic walks).
fn walk_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(root)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            walk_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// The sorted member list of a staged image tree.
///
/// Records path, size, sha256 and octal mode for files, plus `dir` lines
/// for directories; paths are relative to `stage_dir` (the image root),
/// with no leading `/`, and the list is sorted by path.
pub fn member_list(stage_dir: &Path) -> Result<Vec<Member>> {
    let mut members = Vec::new();
    walk(stage_dir, "", &mut members)?;
    members.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(members)
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<Member>) -> Result<()> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let meta = entry.metadata()?;
        let mode = meta.permissions().mode() & 0o7777;
        if meta.is_dir() {
            out.push(Member { path: path.clone(), is_dir: true, mode, size: None, sha256: None });
            walk(&entry.path(), &path, out)?;
        } else {
            let file = entry.path();
            out.push(Member {
                path,
                is_dir: false,
                mode,
                size: Some(meta.len()),
                sha256: Some(sha256_file(&file)?),
            });
        }
    }
    Ok(())
}

/// What the manifest says one image path must be.
#[derive(Debug, Clone)]
enum Expected {
    Dir,
    File {
        /// The source, for the error text.
        source: String,
        /// For a `[[tree]]` member: the members-file `(size, sha256, mode)`.
        checked: Option<(u64, String, u32)>,
    },
}

impl Expected {
    fn describe(&self) -> String {
        match self {
            Expected::Dir => "directory".to_string(),
            Expected::File { source, .. } => format!("file from {source}"),
        }
    }
}

/// The manifest's declared image paths (files, dirs, tree members and the
/// directories those imply), keyed by staging-tree path.
fn expected_members(
    manifest: &Manifest,
    manifest_dir: &Path,
) -> Result<BTreeMap<String, Expected>> {
    let mut expected: BTreeMap<String, Expected> = BTreeMap::new();
    for file in &manifest.file {
        let source = match file.source {
            Source::Harvey => format!("tree {}", file.from.as_deref().unwrap_or_default()),
            Source::Rust => format!("workspace {}", file.from.as_deref().unwrap_or_default()),
            Source::Workspace => {
                format!("workspace file {}", file.from.as_deref().unwrap_or_default())
            }
            Source::Generated => {
                format!("generator {}", file.generator.as_deref().unwrap_or_default())
            }
            Source::Tree => "tree".to_string(),
        };
        expected.insert(image_rel(&file.path), Expected::File { source, checked: None });
    }
    for dir in &manifest.dir {
        expected.insert(image_rel(&dir.path), Expected::Dir);
    }
    for tree_entry in &manifest.tree {
        let members_path = manifest_dir.join(&tree_entry.members);
        let text = fs::read_to_string(&members_path).map_err(|e| -> crate::DynError {
            format!(
                "image manifest for \"{}\": [[tree]] {} members file {}: {e}",
                manifest.image,
                tree_entry.path,
                members_path.display()
            )
            .into()
        })?;
        for member in parse_tree_members(&text, &manifest.image, &members_path)? {
            expected.insert(
                join_image(&image_rel(&tree_entry.path), &member.rel),
                Expected::File {
                    source: format!("tree {}/{}", tree_entry.from, member.rel),
                    checked: Some((member.size, member.sha256, member.mode)),
                },
            );
        }
        expected.insert(image_rel(&tree_entry.path), Expected::Dir);
    }
    // Every ancestor of a declared path is a directory in the image (the
    // engine creates it implicitly); the drift check must expect it.
    let paths: Vec<String> = expected.keys().cloned().collect();
    for path in paths {
        let mut parts: Vec<&str> = path.split('/').collect();
        parts.pop();
        let mut prefix = String::new();
        for part in parts {
            if part.is_empty() {
                continue;
            }
            if prefix.is_empty() {
                prefix = part.to_string();
            } else {
                prefix = format!("{prefix}/{part}");
            }
            expected.entry(prefix.clone()).or_insert(Expected::Dir);
        }
    }
    Ok(expected)
}

/// HARN-05's two-way drift check on the staging tree (the exact mkpaqfs
/// input): a staged path no entry declares is `IMAGE-DRIFT unlisted`, a
/// declared path that is not staged is `IMAGE-DRIFT missing`, and a
/// `[[tree]]` member whose size, sha256 or mode disagrees with its members
/// record is `IMAGE-DRIFT changed`.
fn check_drift(
    manifest: &Manifest,
    expected: &BTreeMap<String, Expected>,
    stage_dir: &Path,
) -> Result<()> {
    let actual = member_list(stage_dir)?;
    let actual_by_path: BTreeMap<&str, &Member> =
        actual.iter().map(|member| (member.path.as_str(), member)).collect();
    let mut problems: Vec<String> = Vec::new();
    for member in &actual {
        if !expected.contains_key(member.path.as_str()) {
            problems.push(format!(
                "IMAGE-DRIFT unlisted: image \"{}\" has {} in the staged image but no manifest \
                 entry declares it",
                manifest.image,
                member.path
            ));
        }
    }
    for (path, want) in expected {
        match actual_by_path.get(path.as_str()) {
            None => problems.push(format!(
                "IMAGE-DRIFT missing: image \"{}\" path {} ({}) is declared but not staged",
                manifest.image,
                path,
                want.describe()
            )),
            Some(got) => match want {
                Expected::Dir => {
                    if !got.is_dir {
                        problems.push(format!(
                            "IMAGE-DRIFT changed: image \"{}\" path {} is declared a directory \
                             but staged as a file",
                            manifest.image, path
                        ));
                    }
                }
                Expected::File { source, checked: None } => {
                    if got.is_dir {
                        problems.push(format!(
                            "IMAGE-DRIFT changed: image \"{}\" path {} ({source}) is declared a \
                             file but staged as a directory",
                            manifest.image, path
                        ));
                    }
                }
                Expected::File { source, checked: Some((size, sha256, mode)) } => {
                    if got.is_dir {
                        problems.push(format!(
                            "IMAGE-DRIFT changed: image \"{}\" path {} ({source}) is declared a \
                             file but staged as a directory",
                            manifest.image, path
                        ));
                        continue;
                    }
                    let got_size = got.size.unwrap_or(0);
                    let got_sha = got.sha256.as_deref().unwrap_or("-");
                    if got_size != *size || got_sha != sha256 || got.mode != *mode {
                        problems.push(format!(
                            "IMAGE-DRIFT changed: image \"{}\" path {} ({source}) — the members \
                             file records size {} sha256 {} mode {:o}; the staged file has size \
                             {} sha256 {} mode {:o}",
                            manifest.image,
                            path,
                            size,
                            sha256,
                            mode,
                            got_size,
                            got_sha,
                            got.mode
                        ));
                    }
                }
            },
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        problems.push(
            "manifest and image cannot drift in either direction (HARN-05, D-15); fix the \
             manifest or the tree, never the check"
                .to_string(),
        );
        Err(problems.join("\n").into())
    }
}

/// Rust artifacts must resolve inside the workspace but outside the supplied tree roots.
/// Replacements must differ from the original bytes; new members must come from
/// `target/std/` and use an unoccupied path.
#[cfg(test)]
fn check_provenance(
    manifest: &Manifest,
    tree: &Path,
    harvey_roots: &[PathBuf],
    workspace: &Path,
) -> Result<()> {
    check_provenance_optional(manifest, Some(tree), harvey_roots, workspace)
}

/// Without a tree, `replaces` records provenance only. Workspace containment and
/// new-member checks still apply.
fn check_provenance_optional(
    manifest: &Manifest,
    tree: Option<&Path>,
    harvey_roots: &[PathBuf],
    workspace: &Path,
) -> Result<()> {
    let canonical_workspace = workspace.canonicalize().map_err(|e| -> crate::DynError {
        format!(
            "image manifest for \"{}\": workspace {}: {e}",
            manifest.image,
            workspace.display()
        )
        .into()
    })?;
    let roots: Vec<PathBuf> =
        harvey_roots.iter().filter_map(|root| root.canonicalize().ok()).collect();
    for file in manifest.file.iter().filter(|file| file.source == Source::Rust) {
        let from = file.from.as_deref().unwrap_or_default();
        let src = workspace.join(from);
        let canonical_src = src.canonicalize().map_err(|e| -> crate::DynError {
            format!(
                "IMAGE-PATH: image \"{}\" entry {} source {}: {e}",
                manifest.image,
                file.path,
                src.display()
            )
            .into()
        })?;
        if !canonical_src.starts_with(&canonical_workspace) {
            return Err(format!(
                "IMAGE-PATH: image \"{}\" entry {} source {} resolves to {} outside the workspace \
                 {} — a rust artifact must come from r9's own build",
                manifest.image,
                file.path,
                from,
                canonical_src.display(),
                canonical_workspace.display()
            )
            .into());
        }
        for root in &roots {
            if canonical_src.starts_with(root) {
                return Err(format!(
                    "IMAGE-PROVENANCE: image \"{}\" entry {} `from` = {} resolves into the Harvey \
                     tree {} — an entry marked rust must come from r9's Rust build, never a \
                     Harvey tree (HARN-05)",
                    manifest.image,
                    file.path,
                    from,
                    root.display()
                )
                .into());
            }
        }
        let Some(replaces) = file.replaces.as_deref() else {
            check_new_member(manifest, file, &canonical_src, &canonical_workspace, tree)?;
            continue;
        };
        let Some(tree) = tree else {
            continue;
        };
        let replaced = tree.join(replaces);
        if !replaced.is_file() {
            return Err(format!(
                "IMAGE-PATH: image \"{}\" entry {} `replaces` = {} is not a file in the Harvey \
                 tree ({}) — the rust entry must name the artifact it stands in for (HARN-05)",
                manifest.image,
                file.path,
                replaces,
                replaced.display()
            )
            .into());
        }
        let rust_sha = sha256_file(&canonical_src)?;
        let replaced_sha = sha256_file(&replaced)?;
        if rust_sha == replaced_sha {
            return Err(format!(
                "IMAGE-PROVENANCE: image \"{}\" entry {} from {} is identical to the Harvey \
                 artifact {} it replaces — the swap is never a relabelled Harvey binary (HARN-05)",
                manifest.image,
                file.path,
                from,
                replaces
            )
            .into());
        }
    }
    Ok(())
}

/// Require a new std artifact at an unoccupied image path.
fn check_new_member(
    manifest: &Manifest,
    file: &FileEntry,
    canonical_src: &Path,
    canonical_workspace: &Path,
    tree: Option<&Path>,
) -> Result<()> {
    let from = file.from.as_deref().unwrap_or_default();
    let std_dir = canonical_workspace.join("target").join("std");
    if !canonical_src.starts_with(&std_dir) {
        return Err(format!(
            "IMAGE-PROVENANCE: image \"{}\" entry {} `from` = {} is a new member (no `replaces`) \
             but not an std build's artifact under {} — cargo xtask std writes them there",
            manifest.image,
            file.path,
            from,
            std_dir.display()
        )
        .into());
    }
    let relative = file.path.trim_start_matches('/');
    let declared_elsewhere = manifest
        .file
        .iter()
        .filter(|other| other.path == file.path)
        .count()
        > 1
        || manifest.tree.iter().any(|t| {
            let prefix = t.path.trim_start_matches('/');
            relative.starts_with(prefix) && relative[prefix.len()..].starts_with('/')
        });
    if declared_elsewhere {
        return Err(format!(
            "IMAGE-PROVENANCE: image \"{}\" entry {} is a new member (no `replaces`) but another \
             entry declares its path — to stand in for a member, name it in `replaces`",
            manifest.image, file.path
        )
        .into());
    }
    let Some(tree) = tree else {
        return Ok(());
    };
    let harveys = tree.join(relative);
    if harveys.exists() {
        return Err(format!(
            "IMAGE-PROVENANCE: image \"{}\" entry {} is a new member (no `replaces`) but the Harvey \
             tree has a file at its path ({}) — to stand in for it, name it in `replaces`",
            manifest.image,
            file.path,
            harveys.display()
        )
        .into());
    }
    Ok(())
}

/// The per-bake generator state: the authdomain directory (deleted after
/// staging) and the authdom token the ndb substitution needs.
#[derive(Debug, Default)]
struct GeneratedBake {
    authdomain_dir: Option<PathBuf>,
    authdom: Option<String>,
}

/// Parse the generator's `auth-creds` artifact: exactly two
/// newline-terminated key=value lines, `user=` then `password=`, values in
/// the `[A-Za-z0-9_.-]` class the gates parse.  The error text never
/// carries a line's contents.
fn parse_creds<'a>(text: &'a str, image: &str) -> Result<(&'a str, &'a str)> {
    if !text.ends_with('\n') {
        return Err(format!(
            "IMAGE-GENERATOR authdomain: the auth-creds artifact for image \"{image}\" is not \
             newline-terminated"
        )
        .into());
    }
    let mut lines = text.lines();
    let user_line = lines
        .next()
        .ok_or_else(|| -> crate::DynError {
            format!("IMAGE-GENERATOR authdomain: the auth-creds artifact for image \"{image}\" is empty")
                .into()
        })?;
    let password_line = lines.next().ok_or_else(|| -> crate::DynError {
        format!(
            "IMAGE-GENERATOR authdomain: the auth-creds artifact for image \"{image}\" has one line \
             — want `user=` then `password=`"
        )
        .into()
    })?;
    if lines.next().is_some() {
        return Err(format!(
            "IMAGE-GENERATOR authdomain: the auth-creds artifact for image \"{image}\" has more \
             than two lines — want `user=` then `password=`"
        )
        .into());
    }
    let user = user_line.strip_prefix("user=").ok_or_else(|| -> crate::DynError {
        format!("IMAGE-GENERATOR authdomain: the auth-creds artifact for image \"{image}\" does not start with `user=`")
            .into()
    })?;
    let password =
        password_line.strip_prefix("password=").ok_or_else(|| -> crate::DynError {
            format!(
                "IMAGE-GENERATOR authdomain: the auth-creds artifact for image \"{image}\" has no \
                 `password=` second line"
            )
            .into()
        })?;
    if !valid_cred_value(user) || !valid_cred_value(password) {
        return Err(format!(
            "IMAGE-GENERATOR authdomain: the auth-creds artifact for image \"{image}\" carries a \
             malformed user or password value (want [A-Za-z0-9_.-])"
        )
        .into());
    }
    Ok((user, password))
}

fn valid_cred_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
}

/// Copy the generator's `auth-creds` to `<image>.creds` with mode 0600,
/// overwriting a previous bake's copy (a second bake always gets fresh
/// values).  Nothing about the file's contents is printed.
fn write_creds(source: &Path, out: &Path, image: &str) -> Result<()> {
    let text = fs::read_to_string(source).map_err(|e| -> crate::DynError {
        format!(
            "IMAGE-GENERATOR authdomain: the generator emitted no readable auth-creds for image \
             \"{image}\" ({}): {e}",
            source.display()
        )
        .into()
    })?;
    let _ = parse_creds(&text, image)?;
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(out)?;
    file.write_all(text.as_bytes())?;
    fs::set_permissions(out, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// Emit a child process's output to the bake log, withholding any line that
/// carries the password (or a `password=` assignment).
fn emit_filtered(log: &mut dyn Write, bytes: &[u8], password: Option<&str>) {
    for line in String::from_utf8_lossy(bytes).lines() {
        let leaks = password.is_some_and(|value| line.contains(value))
            || line.to_ascii_lowercase().contains("password=");
        if leaks {
            let _ = writeln!(log, "image: generator output line withheld (credential material)");
        } else {
            let _ = writeln!(log, "{line}");
        }
    }
}

/// Read a netaddr seam file (`key=value` lines; `#` comments and blanks
/// skipped) into a token-value map.
fn read_seam(path: &Path, image: &str, entry: &str) -> Result<HashMap<String, String>> {
    let text = fs::read_to_string(path).map_err(|e| -> crate::DynError {
        format!(
            "IMAGE-GENERATOR ndb-template: image \"{image}\" entry {entry} seam {}: {e}",
            path.display()
        )
        .into()
    })?;
    let mut values = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            values.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    Ok(values)
}

/// Remove every line containing one of `literals` (mkimage §11e2's
/// `sed "/authdom=@AUTHDOM@/d"`), failing when a literal matches no line:
/// the strip is asserted both ways, so a template drift that removes the
/// row cannot silently leave the auth composition in an image with no
/// domain (T-01-63).
fn strip_lines(
    template: &str,
    literals: &[String],
    image: &str,
    entry: &str,
) -> Result<String> {
    let mut output = template.to_string();
    for literal in literals {
        let mut kept = String::new();
        let mut matched = false;
        for line in output.split_inclusive('\n') {
            if line.contains(literal.as_str()) {
                matched = true;
            } else {
                kept.push_str(line);
            }
        }
        if !matched {
            return Err(format!(
                "IMAGE-GENERATOR ndb-template: image \"{image}\" entry {entry} names strip \
                 literal {literal:?}, which matches no line of the template — the strip must be \
                 asserted both ways"
            )
            .into());
        }
        output = kept;
    }
    Ok(output)
}

/// Substitute the manifest-named tokens and fail on any token left in the
/// output (the template and the manifest's list must agree).
fn substitute_template(
    template: &str,
    tokens: &[String],
    seam: &HashMap<String, String>,
    authdom: Option<&str>,
    image: &str,
    entry: &str,
) -> Result<String> {
    let mut output = template.to_string();
    for token in tokens {
        let name = token.trim_matches('@');
        let value = match name {
            "AUTHDOM" => authdom.map(str::to_string).ok_or_else(|| -> crate::DynError {
                format!(
                    "IMAGE-GENERATOR ndb-template: image \"{image}\" entry {entry} names {token} \
                     but this bake ran no authdomain generator (the per-bake domain is its only \
                     source)"
                )
                .into()
            })?,
            "GUESTV4" => seam_value(seam, "slirp_guestv4", token, image, entry)?,
            "MASKV4" => seam_value(seam, "slirp_maskv4", token, image, entry)?,
            "GWV4" => seam_value(seam, "slirp_gwv4", token, image, entry)?,
            "ETHER" => seam_value(seam, "ether", token, image, entry)?,
            other => {
                return Err(format!(
                    "IMAGE-GENERATOR ndb-template: image \"{image}\" entry {entry} names token \
                     @{other}@, which has no value source — known tokens are @GUESTV4@, \
                     @MASKV4@, @GWV4@, @ETHER@, @AUTHDOM@"
                )
                .into())
            }
        };
        output = output.replace(token, &value);
    }
    if let Some(token) = find_at_token(&output) {
        return Err(format!(
            "IMAGE-GENERATOR ndb-template: image \"{image}\" entry {entry} left an unsubstituted \
             token {token} in the output — the manifest's `tokens` list must name it"
        )
        .into());
    }
    Ok(output)
}

fn seam_value(
    seam: &HashMap<String, String>,
    key: &str,
    token: &str,
    image: &str,
    entry: &str,
) -> Result<String> {
    seam.get(key).cloned().ok_or_else(|| -> crate::DynError {
        format!(
            "IMAGE-GENERATOR ndb-template: image \"{image}\" entry {entry} needs {token} but the \
             seam file carries no `{key}` key"
        )
        .into()
    })
}

/// The first `@[A-Za-z0-9_]+@` token in `text`, if any.
fn find_at_token(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'@' {
            index += 1;
            continue;
        }
        let start = index;
        let mut end = index + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        if end > start + 1 && end < bytes.len() && bytes[end] == b'@' {
            return Some(text[start..=end].to_string());
        }
        index = end;
    }
    None
}

/// The bake-time p9sk1 domain: a fresh generator run (`-o`), the authdom
/// token (`-i`), and the password read from the same run's `auth-creds` for
/// output filtering.  Each bake gets a new directory and a new domain; the
/// generator runs from the resolved tree when the manifest carries one
/// (its `authdomain.local` default), the workspace otherwise.
fn generate_authdomain(
    manifest: &Manifest,
    base: &Path,
    out_dir: &Path,
    generator: Option<&Path>,
    log: &mut dyn Write,
) -> Result<GeneratedBake> {
    let has_entries = manifest
        .file
        .iter()
        .any(|file| file.source == Source::Generated && file.generator.as_deref() == Some("authdomain"));
    if !has_entries {
        return Ok(GeneratedBake::default());
    }
    let generator = generator.ok_or_else(|| -> crate::DynError {
        "R9_AUTHDOMAIN_GEN is not set — the manifest carries a generator = \"authdomain\" entry, \
         and the host p9sk1 generator is the only source of the per-bake domain (the devshell \
         exports it where the Linux-only authdomain-gen builds; the Mac devshell leaves it unset)"
            .into()
    })?;
    if !generator.is_file() {
        return Err(format!(
            "R9_AUTHDOMAIN_GEN names {} but it is not a file — name the host authdomain-gen binary",
            generator.display()
        )
        .into());
    }
    let dir = out_dir.join(format!("{}.authdom", manifest.image));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    let output = Command::new(generator)
        .arg("-o")
        .arg(&dir)
        .current_dir(base)
        .output()
        .map_err(|e| -> crate::DynError {
            format!(
                "IMAGE-GENERATOR authdomain: spawn {} -o {}: {e}",
                generator.display(),
                dir.display()
            )
            .into()
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let filtered: Vec<&str> = stderr
            .lines()
            .filter(|line| !line.to_ascii_lowercase().contains("password="))
            .collect();
        let _ = fs::remove_dir_all(&dir);
        return Err(format!(
            "IMAGE-GENERATOR authdomain: {} -o {} failed ({}); the bake needs a fresh p9sk1 \
             domain for image \"{}\"{}",
            generator.display(),
            dir.display(),
            output.status,
            manifest.image,
            if filtered.is_empty() {
                String::new()
            } else {
                format!("\n{}", filtered.join("\n"))
            }
        )
        .into());
    }
    let creds_path = dir.join("auth-creds");
    let creds = fs::read_to_string(&creds_path).map_err(|e| -> crate::DynError {
        format!(
            "IMAGE-GENERATOR authdomain: {} -o {} emitted no readable auth-creds: {e}",
            generator.display(),
            dir.display()
        )
        .into()
    })?;
    let (_, password) = parse_creds(&creds, &manifest.image)?;
    emit_filtered(log, &output.stdout, Some(password));
    emit_filtered(log, &output.stderr, Some(password));
    let info = Command::new(generator)
        .arg("-i")
        .arg(&dir)
        .current_dir(base)
        .output()
        .map_err(|e| -> crate::DynError {
            format!(
                "IMAGE-GENERATOR authdomain: spawn {} -i {}: {e}",
                generator.display(),
                dir.display()
            )
            .into()
        })?;
    if !info.status.success() {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!(
            "IMAGE-GENERATOR authdomain-pairing: {} -i {} failed ({}); the authdom token is the \
             ndb substitution source",
            generator.display(),
            dir.display(),
            info.status
        )
        .into());
    }
    let stdout = String::from_utf8_lossy(&info.stdout);
    let authdom = stdout.lines().find_map(|line| {
        line.strip_prefix("authdom:").map(str::trim).filter(|value| !value.is_empty())
    });
    let Some(authdom) = authdom else {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!(
            "IMAGE-GENERATOR authdomain-pairing: {} -i {} printed no authdom token — the per-bake \
             domain did not report its authdom, so the ndb substitution cannot be paired",
            generator.display(),
            dir.display()
        )
        .into());
    };
    let _ = writeln!(
        log,
        "image: authdomain generated a fresh p9sk1 domain for \"{}\" at {} (authdom {})",
        manifest.image,
        dir.display(),
        authdom
    );
    Ok(GeneratedBake { authdomain_dir: Some(dir), authdom: Some(authdom.to_string()) })
}

/// The D-02 pairing assert over the STAGED copies: a scratch twin named
/// with the produced artifacts, then `authdomain-gen -V`.  Refusal is
/// `IMAGE-GENERATOR authdomain-pairing` and the twin is removed.
fn verify_authdomain_pairing(
    manifest: &Manifest,
    stage_dir: &Path,
    base: &Path,
    generator: &Path,
    out_dir: &Path,
    log: &mut dyn Write,
) -> Result<()> {
    let entries: Vec<&FileEntry> = manifest
        .file
        .iter()
        .filter(|file| {
            file.source == Source::Generated && file.generator.as_deref() == Some("authdomain")
        })
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    let verify = out_dir.join(format!("{}.authdom-verify", manifest.image));
    if verify.exists() {
        fs::remove_dir_all(&verify)?;
    }
    fs::create_dir_all(&verify)?;
    for entry in &entries {
        let member = entry.from.as_deref().unwrap_or_default();
        let staged = stage_dir.join(image_rel(&entry.path));
        fs::copy(&staged, verify.join(member)).map_err(|e| -> crate::DynError {
            format!(
                "IMAGE-GENERATOR authdomain-pairing: image \"{}\" cannot stage {} for the pairing \
                 assert: {e}",
                manifest.image, member
            )
            .into()
        })?;
    }
    let output = Command::new(generator)
        .arg("-V")
        .arg(&verify)
        .current_dir(base)
        .output()
        .map_err(|e| -> crate::DynError {
            format!(
                "IMAGE-GENERATOR authdomain-pairing: spawn {} -V {}: {e}",
                generator.display(),
                verify.display()
            )
            .into()
        })?;
    if !output.status.success() {
        let _ = fs::remove_dir_all(&verify);
        return Err(format!(
            "IMAGE-GENERATOR authdomain-pairing: {} -V REFUSED the staged copies for image \"{}\" \
             ({}); the bake refuses, never ships unpaired auth material",
            generator.display(),
            manifest.image,
            output.status
        )
        .into());
    }
    let _ = writeln!(
        log,
        "image: authdomain pairing verified over the staged copies for \"{}\"",
        manifest.image
    );
    fs::remove_dir_all(&verify)?;
    Ok(())
}


/// generators → two-way drift → Rust provenance → bake → member list.
///
/// `harvey_roots` names every Harvey tree root in play for the provenance
/// prefix check; `out_dir` receives `<image>.stage/`, `<image>.paq` and
/// `<image>.members`.  The tree is never written to (HARN-02).
///
/// A manifest that carries a `generator = "authdomain"` entry resolves the
/// host generator from `R9_AUTHDOMAIN_GEN` (the devshell exports it where
/// the Linux-only tool builds); the environmental lookup is a parameter on
/// [`assemble_checked_with`] so tests never mutate the process environment.
pub fn assemble_checked(
    manifest_path: &Path,
    tree: &Path,
    harvey_roots: &[PathBuf],
    workspace: &Path,
    out_dir: &Path,
    mkpaqfs: &Path,
) -> Result<Assembled> {
    assemble_checked_optional(
        manifest_path,
        Some(tree),
        harvey_roots,
        workspace,
        out_dir,
        mkpaqfs,
    )
}

/// Assemble with an optional bootstrap tree. Pass `None` when all inputs are
/// workspace-local or generated from workspace files.
pub fn assemble_checked_optional(
    manifest_path: &Path,
    tree: Option<&Path>,
    harvey_roots: &[PathBuf],
    workspace: &Path,
    out_dir: &Path,
    mkpaqfs: &Path,
) -> Result<Assembled> {
    let authdomain_gen = std::env::var("R9_AUTHDOMAIN_GEN")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from);
    let mut log = std::io::stdout();
    assemble_checked_with_tree(
        manifest_path,
        tree,
        harvey_roots,
        workspace,
        out_dir,
        mkpaqfs,
        authdomain_gen.as_deref(),
        &mut log,
    )
}

/// The testable seam of [`assemble_checked`]: the generator path and the
/// log sink are explicit, so a unit test can drive a fake generator and
/// scan every line the assembler emits for a password.
#[cfg(test)]
fn assemble_checked_with(
    manifest_path: &Path,
    tree: &Path,
    harvey_roots: &[PathBuf],
    workspace: &Path,
    out_dir: &Path,
    mkpaqfs: &Path,
    authdomain_gen: Option<&Path>,
    log: &mut dyn std::io::Write,
) -> Result<Assembled> {
    assemble_checked_with_tree(
        manifest_path,
        Some(tree),
        harvey_roots,
        workspace,
        out_dir,
        mkpaqfs,
        authdomain_gen,
        log,
    )
}

fn assemble_checked_with_tree(
    manifest_path: &Path,
    tree: Option<&Path>,
    harvey_roots: &[PathBuf],
    workspace: &Path,
    out_dir: &Path,
    mkpaqfs: &Path,
    authdomain_gen: Option<&Path>,
    log: &mut dyn std::io::Write,
) -> Result<Assembled> {
    let text = fs::read_to_string(manifest_path).map_err(|e| -> crate::DynError {
        format!("image manifest {}: {e}", manifest_path.display()).into()
    })?;
    let manifest = parse_manifest(&text)?;
    let manifest_dir = manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(out_dir)?;
    let base = tree.unwrap_or(workspace);
    let generated = generate_authdomain(&manifest, base, out_dir, authdomain_gen, log)?;
    let stage_dir = out_dir.join(format!("{}.stage", manifest.image));
    stage_full_with(&manifest, manifest_dir, tree, workspace, &stage_dir, Some(&generated))?;
    if let Some(domain_dir) = &generated.authdomain_dir {
        let generator = authdomain_gen.ok_or_else(|| -> crate::DynError {
            "R9_AUTHDOMAIN_GEN disappeared between the generate and pairing steps".into()
        })?;
        verify_authdomain_pairing(&manifest, &stage_dir, base, generator, out_dir, log)?;
        let creds_out = out_dir.join(format!("{}.creds", manifest.image));
        write_creds(&domain_dir.join("auth-creds"), &creds_out, &manifest.image)?;
        let _ = writeln!(log, "image: creds {} (mode 0600)", creds_out.display());
        // The per-bake domain is consumed: only the staged copies (inside
        // the stage dir) and the 0600 creds file remain under target/.
        fs::remove_dir_all(domain_dir)?;
    }
    let expected = expected_members(&manifest, manifest_dir)?;
    check_drift(&manifest, &expected, &stage_dir)?;
    check_provenance_optional(&manifest, tree, harvey_roots, workspace)?;
    fs::create_dir_all(out_dir)?;
    let paq = out_dir.join(format!("{}.paq", manifest.image));
    bake(mkpaqfs, &stage_dir, &paq)?;
    let members = member_list(&stage_dir)?;
    let members_path = out_dir.join(format!("{}.members", manifest.image));
    write_members(&members, &members_path)?;
    let sha256 = sha256_file(&paq)?;
    let r9_members: Vec<String> = manifest
        .file
        .iter()
        .filter(|file| matches!(file.source, Source::Rust | Source::Workspace))
        .map(|file| file.path.trim_start_matches('/').to_string())
        .collect();
    Ok(Assembled {
        arch: manifest.arch,
        image: manifest.image,
        stage_dir,
        paq,
        members_path,
        members,
        sha256,
        r9_members,
    })
}

/// Write a member list, one [`Member::line`] per line, creating the
/// parent directory as needed.
pub fn write_members(list: &[Member], path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut text = String::new();
    for member in list {
        text.push_str(&member.line());
        text.push('\n');
    }
    fs::write(path, text)?;
    Ok(())
}

/// Bake `stage_dir` into `out` with the resolved archive builder.
pub fn bake(mkpaqfs: &Path, stage_dir: &Path, out: &Path) -> Result<()> {
    let mut cmd = Command::new(mkpaqfs);
    cmd.arg("-o").arg(out).arg(stage_dir);
    let status = cmd.status().map_err(|e| -> crate::DynError {
        format!("spawn mkpaqfs {}: {e}", mkpaqfs.display()).into()
    })?;
    if !status.success() {
        return Err(format!("mkpaqfs {} -o {} {} failed: {status}", mkpaqfs.display(), out.display(), stage_dir.display()).into());
    }
    Ok(())
}

/// List unique programs to build before staging, including libtest targets. Only Rust
/// paths under `target/std/` ending in `.elf` participate.
pub fn std_programs(manifest: &Manifest) -> Vec<String> {
    let mut programs: Vec<String> = Vec::new();
    for file in &manifest.file {
        if file.source != Source::Rust {
            continue;
        }
        let Some(program) = file.from.as_deref().and_then(std_program_name) else {
            continue;
        };
        if !programs.iter().any(|p| p == program) {
            programs.push(program.to_string());
        }
    }
    programs
}

/// Return the program's libtest package, or `None` for an example or absent entry.
pub fn std_test_package(manifest: &Manifest, program: &str) -> Option<String> {
    manifest
        .file
        .iter()
        .find(|file| {
            file.source == Source::Rust
                && file.from.as_deref().and_then(std_program_name) == Some(program)
        })?
        .test
        .clone()
}

/// The program an artifact under `target/std/` is (`<program>.elf`), the
/// name `std_programs` collects.
fn std_program_name(from: &str) -> Option<&str> {
    from.strip_prefix("target/std/")
        .and_then(|rest| rest.rsplit('/').next())
        .and_then(|name| name.strip_suffix(".elf"))
}

/// The paths a manifest's bake depends on (the staleness check reads their
/// mtimes): every `harvey` source, every `rust`/`workspace` input, every
/// `[[tree]]` source file, and the `[[tree]]` members files.
pub fn input_paths(
    manifest: &Manifest,
    manifest_dir: &Path,
    tree: &Path,
    workspace: &Path,
) -> Vec<PathBuf> {
    input_paths_optional(manifest, manifest_dir, Some(tree), workspace)
}

/// Collect inputs for the staleness check with an optional bootstrap tree.
pub fn input_paths_optional(
    manifest: &Manifest,
    manifest_dir: &Path,
    tree: Option<&Path>,
    workspace: &Path,
) -> Vec<PathBuf> {
    let mut inputs = Vec::new();
    for file in &manifest.file {
        match file.source {
            Source::Harvey => {
                if let (Some(from), Some(tree)) = (&file.from, tree) {
                    inputs.push(tree.join(from));
                }
            }
            Source::Rust => {
                if let Some(from) = &file.from {
                    inputs.push(workspace.join(from));
                }
            }
            Source::Workspace => {
                if let Some(from) = &file.from {
                    inputs.push(workspace.join(from));
                }
            }
            Source::Generated => {
                if file.generator.as_deref() == Some("ndb-template") {
                    let base = match file.template_source.unwrap_or(Source::Harvey) {
                        Source::Harvey => tree,
                        Source::Workspace => Some(workspace),
                        _ => None,
                    };
                    if let (Some(from), Some(base)) = (&file.from, base) {
                        inputs.push(base.join(from));
                    }
                    if let (Some(seam), Some(base)) = (&file.seam, base) {
                        inputs.push(base.join(seam));
                    }
                }
            }
            Source::Tree => {}
        }
    }
    for tree_entry in &manifest.tree {
        inputs.push(manifest_dir.join(&tree_entry.members));
        let base = match tree_entry.source.unwrap_or(Source::Harvey) {
            Source::Harvey => tree,
            Source::Workspace => Some(workspace),
            _ => None,
        };
        if let Some(base) = base {
            let mut files = Vec::new();
            if walk_files(&base.join(&tree_entry.from), &mut files).is_ok() {
                inputs.extend(files);
            }
        }
    }
    inputs
}

/// sha256 of a file via a host tool — no new crates.  coreutils
/// `sha256sum` (nix devshell, linux) first, macOS `shasum` as fallback.
pub fn sha256_file(path: &Path) -> Result<String> {
    let out = Command::new("sha256sum")
        .arg(path)
        .output()
        .or_else(|_| Command::new("shasum").arg("-a").arg("256").arg(path).output())
        .map_err(|e| -> crate::DynError {
            format!("no sha256 tool on PATH (tried sha256sum, shasum): {e}").into()
        })?;
    if !out.status.success() {
        return Err(format!("sha256 of {} failed: {}", path.display(), out.status).into());
    }
    let text = String::from_utf8(out.stdout)?;
    Ok(text.split_whitespace().next().unwrap_or("").to_string())
}

/// Parse a reference bake's member list (the D-29 comparison input).  The
/// same `<path> file <mode> <size> <sha256>` / `<path> dir <mode> - -`
/// shape the engine writes; a leading `/` is normalised away, and a
/// `sha256` field of `opaque` (auth material) is kept verbatim so
/// [`compare_members`] compares it by path, size and mode only.
pub fn parse_reference_members(text: &str) -> Result<Vec<Member>> {
    let mut members = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "reference member list line {} is not `<path> file|dir <mode> <size> <sha256>`: \
                 {line:?}",
                index + 1
            )
            .into());
        }
        let path = fields[0].trim_start_matches('/').trim_end_matches('/').to_string();
        let mode = u32::from_str_radix(fields[2], 8).map_err(|_| -> crate::DynError {
            format!("reference member list line {}: mode {:?} is not octal", index + 1, fields[2])
                .into()
        })?;
        match fields[1] {
            "dir" => members.push(Member { path, is_dir: true, mode, size: None, sha256: None }),
            "file" => {
                let size = fields[3].parse::<u64>().map_err(|_| -> crate::DynError {
                    format!(
                        "reference member list line {}: size {:?} is not a byte count",
                        index + 1,
                        fields[3]
                    )
                    .into()
                })?;
                members.push(Member {
                    path,
                    is_dir: false,
                    mode,
                    size: Some(size),
                    sha256: Some(fields[4].to_string()),
                })
            }
            other => {
                return Err(format!(
                    "reference member list line {}: kind {other:?} is not one of \"file\", \
                     \"dir\"",
                    index + 1
                )
                .into())
            }
        }
    }
    Ok(members)
}

/// D-29's member-list comparison: assembled versus the reference bake.
///
/// Passes on identical lists; fails naming each added, removed or changed
/// path (member lists, never byte differentials — assumption A12 was
/// refuted).  A reference entry whose sha256 field is `opaque` is compared
/// by path, size and mode only.
pub fn compare_members(assembled: &Assembled, reference: &[Member]) -> Result<()> {
    let reference_by_path: BTreeMap<&str, &Member> =
        reference.iter().map(|member| (member.path.as_str(), member)).collect();
    let assembled_by_path: BTreeMap<&str, &Member> =
        assembled.members.iter().map(|member| (member.path.as_str(), member)).collect();
    let mut differences: Vec<String> = Vec::new();
    let mut built_here: Vec<String> = Vec::new();
    let mut replaced_here: Vec<String> = Vec::new();
    for member in &assembled.members {
        let r9_member = assembled.r9_members.iter().any(|p| p == &member.path);
        match reference_by_path.get(member.path.as_str()) {
            // An r9-built member (a `rust` entry) is not in the Harvey
            // reference bake by nature; reported, never a difference.
            None if r9_member => built_here.push(format!("  r9-built: {}", member.line())),
            None => differences.push(format!("  added: {}", member.line())),
            Some(want) => {
                if member.is_dir != want.is_dir {
                    differences.push(format!(
                        "  changed: {} (assembled {}, reference {})",
                        member.path,
                        if member.is_dir { "directory" } else { "file" },
                        if want.is_dir { "directory" } else { "file" }
                    ));
                } else if member.mode != want.mode {
                    differences.push(format!(
                        "  changed: {} (mode {:o} != reference {:o})",
                        member.path, member.mode, want.mode
                    ));
                } else if !member.is_dir && r9_member {
                    // Replacements must retain the path, kind and mode but may differ in
                    // size and hash.
                    replaced_here.push(format!("  r9-replaced: {}", member.line()));
                } else if !member.is_dir {
                    if member.size != want.size {
                        differences.push(format!(
                            "  changed: {} (size {:?} != reference {:?})",
                            member.path, member.size, want.size
                        ));
                    }
                    let reference_sha = want.sha256.as_deref().unwrap_or("-");
                    if reference_sha != "opaque" && member.sha256.as_deref() != Some(reference_sha)
                    {
                        differences.push(format!(
                            "  changed: {} (sha256 {:?} != reference {reference_sha})",
                            member.path, member.sha256
                        ));
                    }
                }
            }
        }
    }
    for want in reference {
        if !assembled_by_path.contains_key(want.path.as_str()) {
            differences.push(format!("  removed: {}", want.line()));
        }
    }
    if !built_here.is_empty() {
        println!(
            "image {}/{}: {} r9-owned member(s) the reference bake does not have (rust builds and \
             workspace files):\n{}",
            assembled.arch,
            assembled.image,
            built_here.len(),
            built_here.join("\n")
        );
    }
    if !replaced_here.is_empty() {
        println!(
            "image {}/{}: {} r9-built member(s) replacing Harvey reference binaries:\n{}",
            assembled.arch,
            assembled.image,
            replaced_here.len(),
            replaced_here.join("\n")
        );
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "image {}/{} differs from the reference member list (D-29):\n{}",
            assembled.arch,
            assembled.image,
            differences.join("\n")
        )
        .into())
    }
}

/// Emit a manifest from a reference bake's member list (D-29 / HARN-03's
/// tooling): map each reference file to the tree file with the same
/// sha256, preferring the identical relative path, then an identical
/// basename, then the lexically first; map reference dirs to `[[dir]]`;
/// write a `generator = "UNRESOLVED"` entry, with a comment saying why, for
/// every file no tree file matches.  `parse_manifest` rejects UNRESOLVED,
/// so an emitted manifest can never silently omit a file.
pub fn emit_manifest(
    reference: &[Member],
    tree: &Path,
    arch: &str,
    image: &str,
) -> Result<Emitted> {
    let index = tree_sha_index(tree)?;
    let mut text = String::new();
    text.push_str(
        "# Derived from a reference bake's member list by `cargo xtask image --emit-manifest`.\n\
         # Every file maps to the tree file with the same sha256 (identical relative path\n\
         # first, then identical basename, then the lexically first); UNRESOLVED entries fail\n\
         # parse_manifest, so a manifest can never silently omit a file.\n\n",
    );
    text.push_str(&format!("schema = 1\narch = \"{arch}\"\nimage = \"{image}\"\n"));
    let mut unresolved = Vec::new();
    for member in reference {
        if member.is_dir {
            text.push_str(&format!("\n[[dir]]\npath = \"/{}\"\n", member.path));
            continue;
        }
        let sha = member.sha256.as_deref().unwrap_or("");
        if sha.is_empty() || sha == "opaque" {
            unresolved.push(member.path.clone());
            text.push_str(&format!(
                "\n# UNRESOLVED: reference {} has no content sha256 ({sha:?}) to match against the \
                 tree\n[[file]]\npath = \"/{}\"\nsource = \"generated\"\ngenerator = \
                 \"UNRESOLVED\"\nmode = \"0{:o}\"\n",
                member.path, member.path, member.mode
            ));
            continue;
        }
        match pick_tree_candidate(index.get(sha), &member.path) {
            Some(candidate) => text.push_str(&format!(
                "\n[[file]]\npath = \"/{}\"\nsource = \"harvey\"\nfrom = \"{}\"\nmode = \"0{:o}\"\n",
                member.path, candidate, member.mode
            )),
            None => {
                unresolved.push(member.path.clone());
                text.push_str(&format!(
                    "\n# UNRESOLVED: no tree file matches sha256 {sha} (reference {}, size {})\n\
                     [[file]]\npath = \"/{}\"\nsource = \"generated\"\ngenerator = \
                     \"UNRESOLVED\"\nmode = \"0{:o}\"\n",
                    member.path,
                    member.size.unwrap_or(0),
                    member.path,
                    member.mode
                ));
            }
        }
    }
    Ok(Emitted { text, unresolved })
}

/// Prefer the identical relative path, then an identical basename, then the
/// lexically first candidate (the index's vectors are sorted).
fn pick_tree_candidate(candidates: Option<&Vec<String>>, reference_path: &str) -> Option<String> {
    let candidates = candidates?;
    if let Some(candidate) = candidates.iter().find(|candidate| *candidate == reference_path) {
        return Some(candidate.clone());
    }
    let basename = reference_path.rsplit('/').next().unwrap_or(reference_path);
    if let Some(candidate) =
        candidates.iter().find(|candidate| candidate.rsplit('/').next() == Some(basename))
    {
        return Some(candidate.clone());
    }
    candidates.first().cloned()
}

/// Every tree file indexed by sha256, tree-relative paths sorted.
fn tree_sha_index(tree: &Path) -> Result<HashMap<String, Vec<String>>> {
    let mut files = Vec::new();
    walk_files(tree, &mut files)?;
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    for file in files {
        let rel = file
            .strip_prefix(tree)
            .map_err(|e| -> crate::DynError { format!("tree file {}: {e}", file.display()).into() })?
            .to_string_lossy()
            .into_owned();
        let sha = sha256_file(&file)?;
        index.entry(sha).or_default().push(rel);
    }
    for candidates in index.values_mut() {
        candidates.sort();
    }
    Ok(index)
}

/// The tier-0 library list parser (the pinned data recipe: skip `#` lines
/// and blanks, take the first whitespace field), as spikes/s4/tier.nix does.
pub fn parse_tier_list(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            trimmed.split_whitespace().next().map(str::to_string)
        })
        .collect()
}

/// HARN-03's library table check: every name in the pinned tier-0 list must
/// have a `[[library]]` entry (`in_image = false`) whose `from` file exists
/// in the tree.  Reports every gap, not just the first.
pub fn check_libraries(manifest: &Manifest, tree: &Path, tier0_list_text: &str) -> Result<()> {
    let mut problems: Vec<String> = Vec::new();
    for name in parse_tier_list(tier0_list_text) {
        match manifest.library.iter().find(|library| library.name == name) {
            None => problems.push(format!("{name}: no [[library]] entry in image \"{}\"", manifest.image)),
            Some(library) => {
                if library.in_image {
                    problems.push(format!("{name}: in_image = true (libraries are not image members)"));
                }
                if let Some(source) = library.source {
                    if source != Source::Harvey {
                        problems.push(format!(
                            "{name}: source must be harvey (the tree-relative archive)"
                        ));
                    }
                }
                let path = tree.join(&library.from);
                if !path.is_file() {
                    problems.push(format!("{name}: {} is missing from the tree", path.display()));
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "libraries: image \"{}\" does not satisfy the tier-0 list:\n  {}",
            manifest.image,
            problems.join("\n  ")
        )
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn sample_manifest() -> String {
        "\
schema = 1
arch = \"arm64\"
image = \"smoke\"

[[file]]
path = \"/init\"
source = \"harvey\"
from = \"build/aarch64/smoke-out/init\"
mode = \"0775\"

[[file]]
path = \"/hello\"
source = \"harvey\"
from = \"build/aarch64/smoke-out/hello\"
mode = \"0755\"

[[dir]]
path = \"/proc\"
"
        .to_string()
    }

    /// A per-test scratch root under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("r9-image-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Build a tree of files under `scratch/tree`.
    fn tree_with(scratch: &Scratch, files: &[(&str, &[u8])]) -> PathBuf {
        let tree = scratch.0.join("tree");
        for (rel, bytes) in files {
            let path = tree.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        tree
    }

    fn sample_tree(scratch: &Scratch) -> PathBuf {
        tree_with(
            scratch,
            &[
                ("build/aarch64/smoke-out/init", b"init-bytes"),
                ("build/aarch64/smoke-out/hello", b"hello"),
            ],
        )
    }

    #[test]
    fn manifest_accepts_schema_one_with_files_and_dirs() {
        let manifest = parse_manifest(&sample_manifest()).unwrap();
        assert_eq!(manifest.schema, 1);
        assert_eq!(manifest.arch, "arm64");
        assert_eq!(manifest.image, "smoke");
        assert_eq!(manifest.file.len(), 2);
        assert_eq!(manifest.dir.len(), 1);
        assert_eq!(manifest.file[0].path, "/init");
        assert_eq!(manifest.file[0].source, Source::Harvey);
    }

    #[test]
    fn manifest_rejects_unknown_keys() {
        let text = sample_manifest().replace("schema = 1", "schema = 1\nbogus = true");
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("bogus"), "{err}");
    }

    #[test]
    fn manifest_rejects_absolute_from() {
        let text = sample_manifest().replace(
            "from = \"build/aarch64/smoke-out/init\"",
            "from = \"/etc/passwd\"",
        );
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("/init"), "{err}");
        assert!(err.contains("tree-relative"), "{err}");
    }

    #[test]
    fn manifest_rejects_dotdot_from() {
        let text = sample_manifest().replace(
            "from = \"build/aarch64/smoke-out/init\"",
            "from = \"build/../../outside\"",
        );
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains(".."), "{err}");
    }

    #[test]
    fn manifest_rejects_non_absolute_image_path() {
        let text = sample_manifest().replace("path = \"/init\"", "path = \"init\"");
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("must start with `/`"), "{err}");
    }

    #[test]
    fn image_name_accepts_one_normal_component() {
        for name in ["smoke", "cpu", "services", "a.b", "x86_64"] {
            validate_image_name(name).unwrap_or_else(|e| panic!("{name:?}: {e}"));
        }
    }

    #[test]
    fn image_name_rejects_traversal_and_separators() {
        for name in [
            "",
            ".",
            "..",
            "../escape",
            "../../escape",
            "a/b",
            "a\\b",
            "foo/",
            "/abs",
        ] {
            let err = validate_image_name(name)
                .expect_err(&format!("{name:?} must be refused"))
                .to_string();
            assert!(err.contains("single normal path component"), "{name:?}: {err}");
        }
    }

    #[test]
    fn manifest_rejects_image_name_escape() {
        let text = sample_manifest().replace("image = \"smoke\"", "image = \"../../escape\"");
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("single normal path component"), "{err}");
        assert!(err.contains("../../escape"), "{err}");
    }

    #[test]
    fn assemble_refuses_an_escaping_image_name_before_any_deletion() {
        let scratch = Scratch::new("image-name-escape");
        let tree = tree_with(&scratch, &[]);
        // The target `../escape.stage` would sit beside `out/`; make it a
        // directory carrying a sentinel so a `remove_dir_all` is visible.
        let escape = scratch.0.join("escape.stage");
        fs::create_dir_all(&escape).unwrap();
        fs::write(escape.join("keep"), b"sentinel").unwrap();

        let manifest = "schema = 1\narch = \"arm64\"\nimage = \"../escape\"\n";
        let manifest_path = scratch.0.join("escape.toml");
        fs::write(&manifest_path, manifest).unwrap();
        let mkpaqfs = fake_mkpaqfs(&scratch);
        let mut log = Vec::new();
        let err = assemble_checked_with(
            &manifest_path,
            &tree,
            std::slice::from_ref(&tree.to_path_buf()),
            &tree,
            &scratch.0.join("out"),
            &mkpaqfs,
            None,
            &mut log,
        )
        .expect_err("an escaping image name must be refused")
        .to_string();
        assert!(err.contains("single normal path component"), "{err}");
        assert_eq!(
            fs::read(escape.join("keep")).unwrap(),
            b"sentinel",
            "the escaping stage directory must not be deleted"
        );
    }

    #[test]
    fn manifest_rejects_duplicate_image_paths() {
        let text = sample_manifest().replace("path = \"/hello\"", "path = \"/init\"");
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("duplicate image path"), "{err}");
    }

    #[test]
    fn manifest_rejects_a_bad_octal_mode() {
        let text = sample_manifest().replace("mode = \"0755\"", "mode = \"u+rwx\"");
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("octal mode"), "{err}");
    }

    /// A rust manifest: the artifact is workspace-relative and names the
    /// Harvey artifact it replaces.
    fn rust_manifest() -> String {
        "\
schema = 1
arch = \"amd64\"
image = \"swap\"

[[file]]
path = \"/amd64/bin/ps\"
source = \"rust\"
from = \"probe/ps.aout\"
replaces = \"amd64/bin/ps\"
mode = \"0775\"
"
        .to_string()
    }

    #[test]
    fn rust_manifest_requires_from_and_a_valid_mode() {
        let manifest = parse_manifest(&rust_manifest()).unwrap();
        assert_eq!(manifest.file[0].source, Source::Rust);
        assert_eq!(manifest.file[0].replaces.as_deref(), Some("amd64/bin/ps"));

        // New members omit `replaces`.
        let text = rust_manifest().replace("replaces = \"amd64/bin/ps\"\n", "");
        let manifest = parse_manifest(&text).unwrap();
        assert_eq!(manifest.file[0].replaces, None);

        let text = rust_manifest().replace("from = \"probe/ps.aout\"\n", "");
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("requires `from`"), "{err}");
    }

    /// Only Rust entries may name a test package, using a single directory name.
    #[test]
    fn a_rust_entry_names_its_test_package_and_no_other_source_does() {
        let suite = rust_manifest()
            .replace("replaces = \"amd64/bin/ps\"\n", "test = \"tests\"\n")
            .replace("probe/ps.aout", "target/std/x86_64/stdsuite.elf");
        let manifest = parse_manifest(&suite).unwrap();
        assert_eq!(manifest.file[0].test.as_deref(), Some("tests"));
        assert_eq!(std_test_package(&manifest, "stdsuite").as_deref(), Some("tests"));
        assert_eq!(std_test_package(&manifest, "other"), None);

        // An example program's entry names no package.
        let examples = parse_manifest(&rust_manifest()).unwrap();
        assert_eq!(examples.file[0].test, None);
        assert_eq!(std_test_package(&examples, "ps"), None);

        for (text, what) in [
            (suite.replace("test = \"tests\"", "test = \"tests/stdsuite\""), "a path in `test`"),
            (suite.replace("test = \"tests\"", "test = \"..\""), "`..` as `test`"),
            (
                sample_manifest().replace("mode = \"0755\"", "mode = \"0755\"\ntest = \"tests\""),
                "`test` on a harvey entry",
            ),
        ] {
            let err = parse_manifest(&text).unwrap_err().to_string();
            assert!(err.contains("`test`"), "{what}: {err}");
        }
    }

    /// A single workspace file.
    fn workspace_manifest() -> String {
        "\
schema = 1
arch = \"amd64\"
image = \"chain\"

[[file]]
path = \"/lib/THIRD_PARTY_LICENSES.md\"
source = \"workspace\"
from = \"THIRD_PARTY_LICENSES.md\"
mode = \"0644\"
"
        .to_string()
    }

    /// The workspace source parses, defaults to 0644, and is a new member
    /// (no `replaces`).
    #[test]
    fn workspace_manifest_parses_and_defaults_to_0644() {
        let manifest = parse_manifest(&workspace_manifest()).unwrap();
        assert_eq!(manifest.file[0].source, Source::Workspace);
        assert_eq!(manifest.file[0].from.as_deref(), Some("THIRD_PARTY_LICENSES.md"));
        assert_eq!(manifest.file[0].mode.as_deref(), Some("0644"));
        assert_eq!(manifest.file[0].replaces, None);

        let text = workspace_manifest().replace("mode = \"0644\"\n", "");
        let manifest = parse_manifest(&text).unwrap();
        assert_eq!(manifest.file[0].mode, None, "the staging default is 0644");
    }

    /// The workspace source rejects an absolute path, `..`, and the fields
    /// of another source kind.
    #[test]
    fn workspace_manifest_rejects_escapes_and_foreign_fields() {
        for (from, what) in [
            ("/etc/passwd", "an absolute `from`"),
            ("../THIRD_PARTY_LICENSES.md", "`..` in `from`"),
            ("licences/../../x", "an inner `..`"),
        ] {
            let text = workspace_manifest()
                .replace("from = \"THIRD_PARTY_LICENSES.md\"", &format!("from = \"{from}\""));
            let err = parse_manifest(&text).unwrap_err().to_string();
            assert!(err.contains("not a plain"), "{what}: {err}");
        }
        for (field, what) in [
            ("replaces = \"lib/x\"", "`replaces`"),
            ("test = \"tests\"", "`test`"),
            ("generator = \"authdomain\"", "`generator`"),
        ] {
            let text = workspace_manifest().replace(
                "mode = \"0644\"",
                &format!("mode = \"0644\"\n{field}"),
            );
            let err = parse_manifest(&text).unwrap_err().to_string();
            assert!(err.contains("must not carry"), "{what}: {err}");
        }
    }

    /// One workspace file is staged byte for byte, with the manifest's mode
    /// or the 0644 default.
    #[test]
    fn stage_copies_one_workspace_file_with_its_mode() {
        let scratch = Scratch::new("workspace-stage");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(&tree).unwrap();
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("THIRD_PARTY_LICENSES.md"), b"licence-bytes\n").unwrap();

        let manifest = parse_manifest(&workspace_manifest()).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &scratch.0, &tree, &workspace, &stage_dir).unwrap();
        let staged = stage_dir.join("lib/THIRD_PARTY_LICENSES.md");
        assert_eq!(fs::read(&staged).unwrap(), b"licence-bytes\n");
        assert_eq!(fs::metadata(&staged).unwrap().permissions().mode() & 0o777, 0o644);

        let text = workspace_manifest().replace("mode = \"0644\"", "mode = \"0600\"");
        let manifest = parse_manifest(&text).unwrap();
        stage_full(&manifest, &scratch.0, &tree, &workspace, &stage_dir).unwrap();
        assert_eq!(fs::metadata(&staged).unwrap().permissions().mode() & 0o777, 0o600);
    }

    /// A missing workspace file, and a symlink escaping the workspace, are
    /// named at assemble time.
    #[test]
    fn stage_refuses_a_missing_or_escaping_workspace_file() {
        let scratch = Scratch::new("workspace-refuse");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(&tree).unwrap();
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(scratch.0.join("outside.txt"), b"outside").unwrap();

        let manifest = parse_manifest(&workspace_manifest()).unwrap();
        let err = stage_full(&manifest, &scratch.0, &tree, &workspace, &scratch.0.join("stage"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("IMAGE-DRIFT missing"), "{err}");
        assert!(err.contains("THIRD_PARTY_LICENSES.md"), "{err}");

        symlink(scratch.0.join("outside.txt"), workspace.join("link")).unwrap();
        let text = workspace_manifest().replace("THIRD_PARTY_LICENSES.md", "link");
        let manifest = parse_manifest(&text).unwrap();
        let err = stage_full(&manifest, &scratch.0, &tree, &workspace, &scratch.0.join("stage"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("IMAGE-PATH"), "{err}");
        assert!(err.contains("outside the workspace"), "{err}");
    }

    /// The assembled image carries the file, its bytes and mode, and the
    /// reference comparison reports it as r9-owned, never a difference.
    #[test]
    fn assemble_stages_a_workspace_file_and_lists_it() {
        let scratch = Scratch::new("workspace-assemble");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(&tree).unwrap();
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(&workspace).unwrap();
        let source = workspace.join("THIRD_PARTY_LICENSES.md");
        fs::write(&source, b"licence-bytes\n").unwrap();

        let manifest_path = scratch.0.join("chain.toml");
        fs::write(&manifest_path, workspace_manifest()).unwrap();
        let mut log = Vec::new();
        let assembled = assemble_checked_with(
            &manifest_path,
            &tree,
            std::slice::from_ref(&tree),
            &workspace,
            &scratch.0.join("out"),
            &fake_mkpaqfs(&scratch),
            None,
            &mut log,
        )
        .unwrap();

        let license = assembled
            .members
            .iter()
            .find(|member| member.path == "lib/THIRD_PARTY_LICENSES.md")
            .expect("the licence is a member");
        assert!(!license.is_dir);
        assert_eq!(license.mode, 0o644);
        assert_eq!(license.size, Some(14));
        assert_eq!(
            license.sha256.as_deref(),
            Some(sha256_file(&source).unwrap().as_str())
        );
        let staged = assembled.stage_dir.join("lib/THIRD_PARTY_LICENSES.md");
        assert_eq!(fs::read(&staged).unwrap(), b"licence-bytes\n");
        assert_eq!(assembled.r9_members, ["lib/THIRD_PARTY_LICENSES.md".to_string()]);
        let reference = [Member {
            path: "lib".to_string(),
            is_dir: true,
            mode: 0o755,
            size: None,
            sha256: None,
        }];
        assert!(
            compare_members(&assembled, &reference).is_ok(),
            "a workspace member is r9-owned, and /lib is in the reference"
        );

        let missing = workspace_manifest().replace("THIRD_PARTY_LICENSES.md", "missing.md");
        fs::write(&manifest_path, missing).unwrap();
        let err = assemble_checked_with(
            &manifest_path,
            &tree,
            std::slice::from_ref(&tree),
            &workspace,
            &scratch.0.join("out2"),
            &fake_mkpaqfs(&scratch),
            None,
            &mut log,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("IMAGE-DRIFT missing"), "{err}");
    }

    /// The staleness check reads a workspace file's mtime too.
    #[test]
    fn input_paths_lists_a_workspace_file() {
        let manifest = parse_manifest(&workspace_manifest()).unwrap();
        let inputs =
            input_paths(&manifest, Path::new("/m"), Path::new("/tree"), Path::new("/ws"));
        assert_eq!(inputs, [PathBuf::from("/ws/THIRD_PARTY_LICENSES.md")]);
    }

    #[test]
    fn stage_copies_entries_with_manifest_mode_and_creates_dirs() {
        let scratch = Scratch::new("stage");
        let tree = sample_tree(&scratch);

        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &tree, &tree, &tree, &stage_dir).unwrap();

        assert_eq!(fs::read(stage_dir.join("init")).unwrap(), b"init-bytes");
        assert_eq!(
            fs::metadata(stage_dir.join("init")).unwrap().permissions().mode() & 0o777,
            0o775
        );
        assert_eq!(
            fs::metadata(stage_dir.join("hello")).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(stage_dir.join("proc").is_dir());
        // The tree source is untouched (read-only discipline).
        assert_eq!(fs::read(tree.join("build/aarch64/smoke-out/init")).unwrap(), b"init-bytes");
    }

    #[test]
    fn stage_recreates_a_stale_stage_dir() {
        let scratch = Scratch::new("restage");
        let tree = sample_tree(&scratch);
        let stage_dir = scratch.0.join("stage");
        fs::create_dir_all(stage_dir.join("leftover")).unwrap();
        fs::write(stage_dir.join("leftover/stale"), b"stale").unwrap();

        let manifest = parse_manifest(&sample_manifest()).unwrap();
        stage_full(&manifest, &tree, &tree, &tree, &stage_dir).unwrap();
        assert!(!stage_dir.join("leftover").exists());
    }

    #[test]
    fn stage_names_the_missing_source_and_the_manifest() {
        let scratch = Scratch::new("missing");
        let tree = tree_with(&scratch, &[("build/aarch64/smoke-out/init", b"init")]);
        // hello is deliberately absent.

        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let err = stage_full(&manifest, &tree, &tree, &tree, &scratch.0.join("stage"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("IMAGE-DRIFT missing"), "{err}");
        assert!(err.contains("smoke"), "{err}");
        assert!(err.contains("build/aarch64/smoke-out/hello"), "{err}");
        assert!(err.contains("/hello"), "{err}");
    }

    #[test]
    fn member_list_is_sorted_and_records_size_sha_mode_and_dirs() {
        let scratch = Scratch::new("members");
        let tree = sample_tree(&scratch);

        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &tree, &tree, &tree, &stage_dir).unwrap();
        let members = member_list(&stage_dir).unwrap();

        let paths: Vec<&str> = members.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, ["hello", "init", "proc"]);

        let hello = &members[0];
        assert!(!hello.is_dir);
        assert_eq!(hello.mode, 0o755);
        assert_eq!(hello.size, Some(5));
        assert_eq!(hello.sha256.as_deref(), Some(sha256_file(&stage_dir.join("hello")).unwrap().as_str()));

        let init = &members[1];
        assert_eq!(init.mode, 0o775);
        assert_eq!(init.size, Some(10));

        let proc = &members[2];
        assert!(proc.is_dir);
        assert_eq!(proc.size, None);
        assert_eq!(proc.sha256, None);
        assert_eq!(proc.line(), format!("proc dir {:o} - -", 0o755));
        assert_eq!(hello.line().split(' ').count(), 5);

        // Writing the list round-trips the exact lines.
        let list_path = scratch.0.join("out/smoke.members");
        write_members(&members, &list_path).unwrap();
        let text = fs::read_to_string(&list_path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("hello file 755 5 "), "{}", lines[0]);
    }

    #[test]
    fn input_paths_lists_only_harvey_sources() {
        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let tree = Path::new("/tree");
        let inputs = input_paths(&manifest, Path::new("/ws/xtask/manifests/arm64"), tree, Path::new("/ws"));
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0], Path::new("/tree/build/aarch64/smoke-out/init"));
    }

    /// Stage the sample manifest, then add a file no entry declares: the
    /// drift check catches the image-side half of HARN-05.
    #[test]
    fn drift_reports_an_unlisted_staged_file() {
        let scratch = Scratch::new("drift-unlisted");
        let tree = sample_tree(&scratch);
        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &tree, &tree, &tree, &stage_dir).unwrap();
        fs::write(stage_dir.join("stray"), b"stray").unwrap();
        let expected = expected_members(&manifest, &tree).unwrap();
        let err = check_drift(&manifest, &expected, &stage_dir).unwrap_err().to_string();
        assert!(err.contains("IMAGE-DRIFT unlisted"), "{err}");
        assert!(err.contains("stray"), "{err}");
        assert!(err.contains("smoke"), "{err}");
    }

    /// A declared entry that is not staged: the manifest-side half.
    #[test]
    fn drift_reports_a_missing_entry() {
        let scratch = Scratch::new("drift-missing");
        let tree = sample_tree(&scratch);
        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &tree, &tree, &tree, &stage_dir).unwrap();
        fs::remove_file(stage_dir.join("hello")).unwrap();
        let expected = expected_members(&manifest, &tree).unwrap();
        let err = check_drift(&manifest, &expected, &stage_dir).unwrap_err().to_string();
        assert!(err.contains("IMAGE-DRIFT missing"), "{err}");
        assert!(err.contains("hello"), "{err}");
        assert!(err.contains("smoke"), "{err}");
    }

    /// A `[[tree]]` entry with a members file: every file under the source
    /// dir lands in the image, and a source file absent from the members
    /// list is unlisted.
    #[test]
    fn tree_entry_expands_every_file_and_flags_an_unlisted_member() {
        let scratch = Scratch::new("tree-unlisted");
        let tree = tree_with(
            &scratch,
            &[("amd64/lib/ndb/local", b"local"), ("amd64/lib/ndb/extra", b"extra")],
        );
        let manifest_text = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[tree]]
path = \"/lib/ndb\"
from = \"amd64/lib/ndb\"
members = \"t.members\"
";
        let manifest = parse_manifest(manifest_text).unwrap();
        let sha = sha256_file(&tree.join("amd64/lib/ndb/local")).unwrap();
        fs::write(scratch.0.join("t.members"), format!("f local 5 {sha} 644\n")).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &scratch.0, &tree, &tree, &stage_dir).unwrap();
        assert_eq!(fs::read(stage_dir.join("lib/ndb/local")).unwrap(), b"local");
        assert_eq!(fs::read(stage_dir.join("lib/ndb/extra")).unwrap(), b"extra");
        assert_eq!(
            fs::metadata(stage_dir.join("lib/ndb/local")).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let expected = expected_members(&manifest, &scratch.0).unwrap();
        let err = check_drift(&manifest, &expected, &stage_dir).unwrap_err().to_string();
        assert!(err.contains("IMAGE-DRIFT unlisted"), "{err}");
        assert!(err.contains("lib/ndb/extra"), "{err}");
    }

    /// A members line whose size disagrees with the source file is
    /// `IMAGE-DRIFT changed`.
    #[test]
    fn tree_entry_flags_a_changed_member() {
        let scratch = Scratch::new("tree-changed");
        let tree = tree_with(&scratch, &[("amd64/lib/ndb/local", b"local")]);
        let manifest_text = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[tree]]
path = \"/lib/ndb\"
from = \"amd64/lib/ndb\"
members = \"t.members\"
";
        let manifest = parse_manifest(manifest_text).unwrap();
        let sha = sha256_file(&tree.join("amd64/lib/ndb/local")).unwrap();
        fs::write(scratch.0.join("t.members"), format!("f local 99 {sha} 644\n")).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &scratch.0, &tree, &tree, &stage_dir).unwrap();
        let expected = expected_members(&manifest, &scratch.0).unwrap();
        let err = check_drift(&manifest, &expected, &stage_dir).unwrap_err().to_string();
        assert!(err.contains("IMAGE-DRIFT changed"), "{err}");
        assert!(err.contains("lib/ndb/local"), "{err}");
        assert!(err.contains("size 99"), "{err}");
    }

    /// A members line naming a file the source dir does not carry is
    /// `IMAGE-DRIFT missing`.
    #[test]
    fn tree_entry_flags_a_listed_file_absent_from_the_source() {
        let scratch = Scratch::new("tree-listed-missing");
        let tree = tree_with(&scratch, &[("amd64/lib/ndb/local", b"local")]);
        let manifest_text = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[tree]]
path = \"/lib/ndb\"
from = \"amd64/lib/ndb\"
members = \"t.members\"
";
        let manifest = parse_manifest(manifest_text).unwrap();
        let sha = sha256_file(&tree.join("amd64/lib/ndb/local")).unwrap();
        fs::write(
            scratch.0.join("t.members"),
            format!("f local 5 {sha} 644\nf gone 1 {sha} 644\n"),
        )
        .unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &scratch.0, &tree, &tree, &stage_dir).unwrap();
        let expected = expected_members(&manifest, &scratch.0).unwrap();
        let err = check_drift(&manifest, &expected, &stage_dir).unwrap_err().to_string();
        assert!(err.contains("IMAGE-DRIFT missing"), "{err}");
        assert!(err.contains("lib/ndb/gone"), "{err}");
    }

    /// HARN-05's provenance rule, first half: a rust artifact that resolves
    /// under a Harvey tree root is refused even when the path looks local.
    #[test]
    fn rust_provenance_rejects_a_source_under_a_harvey_root() {
        let scratch = Scratch::new("provenance-tree");
        let workspace = scratch.0.join("ws");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(workspace.join("probe")).unwrap();
        fs::write(workspace.join("probe/ps.aout"), b"rust-bytes").unwrap();
        fs::create_dir_all(tree.join("amd64/bin")).unwrap();
        fs::write(tree.join("amd64/bin/ps"), b"harvey-bytes").unwrap();
        let manifest = parse_manifest(&rust_manifest()).unwrap();
        // The artifact's own directory is a Harvey tree root: canonicalized,
        // it resolves into the tree and must be refused.
        let roots = vec![workspace.join("probe")];
        let err = check_provenance(&manifest, &tree, &roots, &workspace).unwrap_err().to_string();
        assert!(err.contains("IMAGE-PROVENANCE"), "{err}");
        assert!(err.contains("resolves into the Harvey tree"), "{err}");
        assert!(err.contains("/amd64/bin/ps"), "{err}");
    }

    /// HARN-05's provenance rule, second half: byte-identical to the
    /// Harvey artifact it replaces is refused.
    #[test]
    fn rust_provenance_rejects_bytes_identical_to_the_replaced_artifact() {
        let scratch = Scratch::new("provenance-identical");
        let workspace = scratch.0.join("ws");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(workspace.join("probe")).unwrap();
        fs::write(workspace.join("probe/ps.aout"), b"same-bytes").unwrap();
        fs::create_dir_all(tree.join("amd64/bin")).unwrap();
        fs::write(tree.join("amd64/bin/ps"), b"same-bytes").unwrap();
        let manifest = parse_manifest(&rust_manifest()).unwrap();
        let err = check_provenance(&manifest, &tree, &[], &workspace).unwrap_err().to_string();
        assert!(err.contains("IMAGE-PROVENANCE"), "{err}");
        assert!(err.contains("identical to the Harvey artifact"), "{err}");
    }

    /// A new member must come from `target/std/` and cannot shadow another entry or tree
    /// file.
    #[test]
    fn a_new_rust_member_must_be_an_std_builds_artifact_at_an_unoccupied_path() {
        let new_member = "\
schema = 1
arch = \"amd64\"
image = \"chain\"

[[file]]
path = \"/amd64/bin/rhello\"
source = \"rust\"
from = \"target/std/x86_64/rhello.aout\"

[[file]]
path = \"/amd64/bin/other\"
source = \"rust\"
from = \"target/std/x86_64/other.aout\"
replaces = \"amd64/bin/other\"
";
        let scratch = Scratch::new("provenance-new-member");
        let workspace = scratch.0.join("ws");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(workspace.join("target/std/x86_64")).unwrap();
        fs::write(workspace.join("target/std/x86_64/rhello.aout"), b"r9-bytes").unwrap();
        fs::write(workspace.join("target/std/x86_64/other.aout"), b"r9-bytes-2").unwrap();
        fs::create_dir_all(tree.join("amd64/bin")).unwrap();
        fs::write(tree.join("amd64/bin/other"), b"harvey-bytes").unwrap();

        let manifest = parse_manifest(new_member).unwrap();
        check_provenance(&manifest, &tree, std::slice::from_ref(&tree), &workspace).unwrap();

        // Not an std build's artifact.
        fs::create_dir_all(workspace.join("probe")).unwrap();
        fs::write(workspace.join("probe/rhello.aout"), b"r9-bytes").unwrap();
        let moved = new_member.replace("target/std/x86_64/rhello.aout", "probe/rhello.aout");
        let manifest = parse_manifest(&moved).unwrap();
        let err = check_provenance(&manifest, &tree, &[], &workspace).unwrap_err().to_string();
        assert!(err.contains("IMAGE-PROVENANCE") && err.contains("not an std build's artifact"), "{err}");

        // A Harvey file occupies the path: it must be named in `replaces`.
        fs::write(tree.join("amd64/bin/rhello"), b"harvey-hello").unwrap();
        let manifest = parse_manifest(new_member).unwrap();
        let err = check_provenance(&manifest, &tree, &[], &workspace).unwrap_err().to_string();
        assert!(err.contains("IMAGE-PROVENANCE") && err.contains("the Harvey tree has a file at its path"), "{err}");
        fs::remove_file(tree.join("amd64/bin/rhello")).unwrap();

        // Another entry declaring the path is the parser's own refusal.
        let twice = format!("{new_member}\n[[file]]\npath = \"/amd64/bin/rhello\"\nsource = \"rust\"\nfrom = \"target/std/x86_64/other.aout\"\nreplaces = \"amd64/bin/other\"\n");
        let err = parse_manifest(&twice).unwrap_err().to_string();
        assert!(err.contains("duplicate image path /amd64/bin/rhello"), "{err}");
    }

    /// The programs the assembler builds first: a new member's, and a
    /// stand-in's when its artifact is an std build's — never an artifact
    /// from somewhere else.
    #[test]
    fn std_programs_are_the_std_builds_members_new_or_standing_in() {
        let text = "\
schema = 1
arch = \"amd64\"
image = \"chain\"

[[file]]
path = \"/amd64/bin/rhello\"
source = \"rust\"
from = \"target/std/x86_64/rhello.elf\"

[[file]]
path = \"/amd64/bin/again\"
source = \"rust\"
from = \"target/std/x86_64/rhello.elf\"

[[file]]
path = \"/amd64/bin/wc\"
source = \"rust\"
from = \"target/std/x86_64/wc.elf\"
replaces = \"amd64/bin/wc\"

[[file]]
path = \"/amd64/bin/ps\"
source = \"rust\"
from = \"probe/ps.elf\"
replaces = \"amd64/bin/ps\"

[[file]]
path = \"/amd64/bin/stale\"
source = \"rust\"
from = \"target/std/x86_64/stale.aout\"
";
        let manifest = parse_manifest(text).unwrap();
        // Only the ELF path identifies a program to build.
        assert_eq!(std_programs(&manifest), vec!["rhello".to_string(), "wc".to_string()]);
    }

    /// Parse every committed manifest, including images not assembled by the default
    /// gates.
    #[test]
    fn every_committed_manifest_parses() {
        fn manifests(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    manifests(&path, found);
                } else if path.extension().is_some_and(|e| e == "toml") {
                    found.push(path);
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("manifests");
        let mut found = Vec::new();
        manifests(&root, &mut found);
        found.sort();
        assert!(!found.is_empty(), "no manifest under {}", root.display());
        for path in &found {
            let text = fs::read_to_string(path).unwrap();
            parse_manifest(&text)
                .unwrap_or_else(|e| panic!("{}: {e}", path.strip_prefix(&root).unwrap().display()));
        }
    }

    /// The ticket line's members and generator need `legacy_auth = true`;
    /// the mesh tools' `/adm/keys/` directory does not.
    #[test]
    fn legacy_auth_fences_the_ticket_line_members() {
        let with_member = |path: &str| {
            workspace_manifest().replace("/lib/THIRD_PARTY_LICENSES.md", path)
        };
        for path in LEGACY_AUTH_PATHS {
            let err = parse_manifest(&with_member(path)).unwrap_err().to_string();
            assert!(err.contains("IMAGE-LEGACY-AUTH") && err.contains(path), "{err}");
            let opted = with_member(path).replace("image = \"chain\"", "image = \"chain\"\nlegacy_auth = true");
            parse_manifest(&opted).unwrap();
        }
        parse_manifest(&with_member("/adm/keys/da.sign")).unwrap();
        let text = generator_manifest(None).replace("legacy_auth = true\n", "");
        let err = parse_manifest(&text).unwrap_err().to_string();
        assert!(err.contains("IMAGE-LEGACY-AUTH"), "{err}");
    }

    /// Mesh-only: no shipped image opts into the ticket line.
    #[test]
    fn no_shipped_image_opts_into_the_ticket_line() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("manifests");
        let mut opted = Vec::new();
        for arch in ["amd64", "arm64"] {
            for entry in fs::read_dir(root.join(arch)).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|e| e == "toml") {
                    let manifest = parse_manifest(&fs::read_to_string(&path).unwrap()).unwrap();
                    if manifest.legacy_auth {
                        opted.push(format!("{arch}/{}", manifest.image));
                    }
                }
            }
        }
        opted.sort();
        assert!(opted.is_empty(), "{opted:?}");
    }

    /// acme mounts its pipe on /mnt/acme and rio's window shells mount on /mnt/wsys
    /// (Harvey fsys.c / rio filsysmount); a missing directory fails every acme command.
    #[test]
    fn arm64_manifests_with_acme_or_rio_carry_their_mount_points() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("manifests");
        let mut checked = 0;
        for arch in ["amd64", "arm64"] {
            for entry in fs::read_dir(root.join(arch)).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_none_or(|e| e != "toml") {
                    continue;
                }
                let manifest = parse_manifest(&fs::read_to_string(&path).unwrap()).unwrap();
                let ships = |bin: &str| {
                    manifest.file.iter().any(|f| f.path == format!("/{arch}/bin/{bin}"))
                };
                let has_dir = |dir: &str| manifest.dir.iter().any(|d| d.path == dir);
                let name = format!("{arch}/{}", manifest.image);
                if ships("acme") || manifest.image == "desktop-base" {
                    assert!(has_dir("/mnt/acme"), "{name} requires /mnt/acme");
                    checked += 1;
                }
                if ships("rio") || manifest.image == "desktop-base" {
                    assert!(has_dir("/mnt/wsys"), "{name} requires /mnt/wsys");
                    checked += 1;
                }
            }
        }
        assert!(checked >= 4, "desktop-base (both arches) carries /mnt/acme and /mnt/wsys");
    }

    /// The plumber mounts on /mnt/plumb and reads $home/lib/plumbing, which
    /// includes /sys/lib/plumb/basic and fileaddr (Harvey plumber.c, fsys.c);
    /// an image shipping it (or the desktop-base root) carries the mount point and rules.
    #[test]
    fn manifests_with_the_plumber_carry_its_mount_point_and_rules() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("manifests");
        let mut checked = Vec::new();
        for arch in ["amd64", "arm64"] {
            for entry in fs::read_dir(root.join(arch)).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_none_or(|e| e != "toml") {
                    continue;
                }
                let manifest = parse_manifest(&fs::read_to_string(&path).unwrap()).unwrap();
                let file = |p: &str| manifest.file.iter().find(|f| f.path == p);
                let plumber = file(&format!("/{arch}/bin/plumber"));
                let is_desktop_base = manifest.image == "desktop-base";
                if plumber.is_none() && !is_desktop_base {
                    continue;
                }
                let name = format!("{arch}/{}", manifest.image);
                if let Some(plumber) = plumber {
                    let elf = |tool: &str| {
                        let dir = if arch == "amd64" { "x86_64" } else { "aarch64" };
                        Some(format!("target/std/{dir}/{tool}.elf"))
                    };
                    assert_eq!(plumber.from, elf("plumber"), "{name}: plumber is plumber.elf");
                    let plumb = file(&format!("/{arch}/bin/plumb"));
                    assert_eq!(plumb.and_then(|f| f.from.clone()), elf("plumb"), "{name}: plumb");
                }
                assert!(manifest.dir.iter().any(|d| d.path == "/mnt/plumb"), "{name}: /mnt/plumb");
                for rules in
                    ["/usr/glenda/lib/plumbing", "/sys/lib/plumb/basic", "/sys/lib/plumb/fileaddr"]
                {
                    assert!(file(rules).is_some(), "{name} ships the plumber without {rules}");
                }
                checked.push(name);
            }
        }
        checked.sort();
        assert_eq!(checked, ["amd64/cpu", "amd64/desktop-base", "arm64/desktop-base"]);
    }

    /// The reference comparison reports an r9-built member and does not
    /// differ over it; a member nothing declares is still `added`.
    #[test]
    fn compare_members_reports_r9_built_members_without_differing() {
        let assembled = Assembled {
            arch: "amd64".to_string(),
            image: "chain".to_string(),
            stage_dir: PathBuf::from("/stage"),
            paq: PathBuf::from("/stage/chain.paq"),
            members_path: PathBuf::from("/stage/chain.members"),
            members: vec![
                Member { path: "amd64/bin/ps".to_string(), is_dir: false, mode: 0o755, size: Some(1), sha256: Some("a".to_string()) },
                Member { path: "amd64/bin/rhello".to_string(), is_dir: false, mode: 0o755, size: Some(2), sha256: Some("b".to_string()) },
            ],
            sha256: "digest".to_string(),
            r9_members: vec!["amd64/bin/rhello".to_string()],
        };
        let reference = vec![Member { path: "amd64/bin/ps".to_string(), is_dir: false, mode: 0o755, size: Some(1), sha256: Some("a".to_string()) }];
        compare_members(&assembled, &reference).unwrap();
        let undeclared = Assembled { r9_members: Vec::new(), ..assembled };
        let err = compare_members(&undeclared, &reference).unwrap_err().to_string();
        assert!(err.contains("added: amd64/bin/rhello"), "{err}");
    }

    /// A Rust replacement may change size and hash while retaining kind and mode.
    #[test]
    fn compare_members_allows_r9_replaced_members_matching_kind_and_mode() {
        let member = |path: &str, size: u64, sha: &str| Member {
            path: path.to_string(),
            is_dir: false,
            mode: 0o755,
            size: Some(size),
            sha256: Some(sha.to_string()),
        };
        let reference =
            vec![member("amd64/bin/ps", 1, "a"), member("amd64/bin/hfactotum", 100, "harvey-sha")];
        let assembled = Assembled {
            arch: "amd64".to_string(),
            image: "cpu".to_string(),
            stage_dir: PathBuf::from("/stage"),
            paq: PathBuf::from("/stage/cpu.paq"),
            members_path: PathBuf::from("/stage/cpu.members"),
            members: vec![
                member("amd64/bin/ps", 1, "a"),
                member("amd64/bin/hfactotum", 900, "rust-sha"),
            ],
            sha256: "digest".to_string(),
            r9_members: vec!["amd64/bin/hfactotum".to_string()],
        };
        compare_members(&assembled, &reference).unwrap();

        // A wrong mode on a replaced member still fails.
        let mut wrong_mode = assembled.clone();
        wrong_mode.members[1].mode = 0o644;
        let err = compare_members(&wrong_mode, &reference).unwrap_err().to_string();
        assert!(err.contains("mode 644 != reference 755"), "{err}");

        // An undeclared change still fails on size and sha256.
        let undeclared = Assembled { r9_members: Vec::new(), ..assembled };
        let err = compare_members(&undeclared, &reference).unwrap_err().to_string();
        assert!(err.contains("size Some(900) != reference Some(100)"), "{err}");
    }

    /// A genuine Rust artifact (different bytes, outside the Harvey roots)
    /// passes the provenance check.
    #[test]
    fn rust_provenance_accepts_a_distinct_workspace_artifact() {
        let scratch = Scratch::new("provenance-ok");
        let workspace = scratch.0.join("ws");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(workspace.join("probe")).unwrap();
        fs::write(workspace.join("probe/ps.aout"), b"r9-bytes").unwrap();
        fs::create_dir_all(tree.join("amd64/bin")).unwrap();
        fs::write(tree.join("amd64/bin/ps"), b"harvey-bytes").unwrap();
        let manifest = parse_manifest(&rust_manifest()).unwrap();
        check_provenance(&manifest, &tree, std::slice::from_ref(&tree), &workspace).unwrap();
    }

    /// T-01-38: a Harvey source symlink resolving outside the tree is
    /// `IMAGE-PATH`, not a copy of a host file.
    #[test]
    fn stage_rejects_a_harvey_source_symlink_escaping_the_tree() {
        let scratch = Scratch::new("symlink-escape");
        let tree = scratch.0.join("tree");
        fs::create_dir_all(tree.join("build/aarch64/smoke-out")).unwrap();
        fs::write(scratch.0.join("outside"), b"secret").unwrap();
        symlink(scratch.0.join("outside"), tree.join("build/aarch64/smoke-out/init")).unwrap();
        fs::write(tree.join("build/aarch64/smoke-out/hello"), b"hello").unwrap();
        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let err = stage_full(&manifest, &tree, &tree, &tree, &scratch.0.join("stage"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("IMAGE-PATH"), "{err}");
        assert!(err.contains("outside the Harvey tree"), "{err}");
        assert!(err.contains("/init"), "{err}");
    }

    /// An unknown generator and the reserved UNRESOLVED marker are both
    /// `IMAGE-GENERATOR`; the emitter's marker can never reach assembly.
    #[test]
    fn generated_entries_require_a_registered_generator() {
        let template = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[file]]
path = \"/etc/generated\"
source = \"generated\"
generator = \"BOGUS\"
";
        let err = parse_manifest(template).unwrap_err().to_string();
        assert!(err.contains("IMAGE-GENERATOR"), "{err}");
        assert!(err.contains("BOGUS"), "{err}");

        let err = parse_manifest(&template.replace("BOGUS", "UNRESOLVED")).unwrap_err().to_string();
        assert!(err.contains("IMAGE-GENERATOR"), "{err}");
        assert!(err.contains("UNRESOLVED"), "{err}");
    }

    /// HARN-03: `[[library]]` rows are never staged, and
    /// `check_libraries` names every tier-0 gap.
    #[test]
    fn library_entries_are_never_staged_and_check_libraries_reports_gaps() {
        let scratch = Scratch::new("libraries");
        let tree = tree_with(&scratch, &[("amd64/lib/libc.a", b"archive"), ("amd64/lib/libbio.a", b"bio")]);
        let manifest_text = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[file]]
path = \"/init\"
source = \"harvey\"
from = \"amd64/lib/libc.a\"
mode = \"0644\"

[[library]]
name = \"libc\"
from = \"amd64/lib/libc.a\"
in_image = false
";
        let manifest = parse_manifest(manifest_text).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &tree, &tree, &tree, &stage_dir).unwrap();
        assert!(stage_dir.join("init").is_file());
        assert!(!stage_dir.join("amd64").exists(), "libraries are not image members");

        let list = "# tier0\n\nlibc\t\t# everything links it\nlibbio\n";
        let err = check_libraries(&manifest, &tree, list).unwrap_err().to_string();
        assert!(err.contains("libbio"), "{err}");
        assert!(err.contains("no [[library]] entry"), "{err}");

        let full = format!(
            "{manifest_text}\n[[library]]\nname = \"libbio\"\nfrom = \"amd64/lib/libbio.a\"\n\
             in_image = false\n"
        );
        let manifest = parse_manifest(&full).unwrap();
        check_libraries(&manifest, &tree, list).unwrap();
    }

    #[test]
    fn library_in_image_true_is_rejected_and_members_paths_are_checked() {
        let text = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[library]]
name = \"libc\"
from = \"amd64/lib/libc.a\"
in_image = true
";
        let err = parse_manifest(text).unwrap_err().to_string();
        assert!(err.contains("in_image = true"), "{err}");

        let text = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[tree]]
path = \"/lib\"
from = \"amd64/lib\"
members = \"../t.members\"
";
        let err = parse_manifest(text).unwrap_err().to_string();
        assert!(err.contains("members"), "{err}");
        assert!(err.contains("tree-relative"), "{err}");
    }

    /// The D-29 comparison passes on identical lists and names every
    /// added, removed and changed path.
    #[test]
    fn compare_members_passes_on_identical_lists_and_names_each_difference() {
        let scratch = Scratch::new("compare");
        let tree = sample_tree(&scratch);
        let manifest = parse_manifest(&sample_manifest()).unwrap();
        let stage_dir = scratch.0.join("stage");
        stage_full(&manifest, &tree, &tree, &tree, &stage_dir).unwrap();
        let members = member_list(&stage_dir).unwrap();
        let assembled = Assembled {
            arch: "arm64".to_string(),
            image: "smoke".to_string(),
            stage_dir: stage_dir.clone(),
            paq: scratch.0.join("smoke.paq"),
            members_path: scratch.0.join("smoke.members"),
            members: members.clone(),
            sha256: "digest".to_string(),
            r9_members: Vec::new(),
        };
        compare_members(&assembled, &members).unwrap();

        let mut reference = members.clone();
        reference[0].size = Some(999); // hello's size
        reference[0].sha256 = Some("opaque".to_string()); // …but opaque ignores sha
        let err = compare_members(&assembled, &reference).unwrap_err().to_string();
        assert!(err.contains("changed: hello"), "{err}");
        assert!(err.contains("size"), "{err}");

        let mut reference = members.clone();
        reference[0].sha256 = Some("different".to_string());
        let err = compare_members(&assembled, &reference).unwrap_err().to_string();
        assert!(err.contains("changed: hello"), "{err}");
        assert!(err.contains("sha256"), "{err}");

        let mut reference = members.clone();
        reference.pop(); // drop proc
        reference.push(Member {
            path: "extra".to_string(),
            is_dir: false,
            mode: 0o644,
            size: Some(1),
            sha256: Some("abc".to_string()),
        });
        let err = compare_members(&assembled, &reference).unwrap_err().to_string();
        assert!(err.contains("added: proc dir"), "{err}");
        assert!(err.contains("removed: extra file"), "{err}");
    }

    /// An opaque reference hash compares path, size and mode only.
    #[test]
    fn compare_members_treats_opaque_reference_hashes_by_path_size_and_mode() {
        let assembled = Assembled {
            arch: "arm64".to_string(),
            image: "auth".to_string(),
            stage_dir: PathBuf::from("/stage"),
            paq: PathBuf::from("/stage/auth.paq"),
            members_path: PathBuf::from("/stage/auth.members"),
            members: vec![Member {
                path: "adm/auth".to_string(),
                is_dir: false,
                mode: 0o600,
                size: Some(32),
                sha256: Some("realhash".to_string()),
            }],
            sha256: "digest".to_string(),
            r9_members: Vec::new(),
        };
        let reference = parse_reference_members("adm/auth file 600 32 opaque\n").unwrap();
        compare_members(&assembled, &reference).unwrap();
    }

    /// The emitter maps by sha256, preferring the identical relative path,
    /// then an identical basename, then the lexically first.
    #[test]
    fn emit_manifest_prefers_relative_path_then_basename_then_lexical() {
        let scratch = Scratch::new("emit-prefer");
        let tree = tree_with(
            &scratch,
            &[
                ("amd64/bin/ps", b"ps-bytes"),
                ("build/tools/ps", b"ps-bytes"),
                ("amd64/bin/cat", b"cat-bytes"),
                ("build/a/renamed", b"cat-bytes"),
                ("build/b/zzz", b"zzz-bytes"),
            ],
        );
        let sha_ps = sha256_file(&tree.join("amd64/bin/ps")).unwrap();
        let sha_cat = sha256_file(&tree.join("amd64/bin/cat")).unwrap();
        let sha_zzz = sha256_file(&tree.join("build/b/zzz")).unwrap();
        let reference = parse_reference_members(&format!(
            "amd64/bin/ps file 775 8 {sha_ps}\n\
             amd64/bin/cat file 775 9 {sha_cat}\n\
             /amd64/bin/zzz file 775 9 {sha_zzz}\n"
        ))
        .unwrap();
        let emitted = emit_manifest(&reference, &tree, "amd64", "t").unwrap();
        assert!(emitted.unresolved.is_empty(), "{:?}", emitted.unresolved);
        assert!(emitted.text.contains("from = \"amd64/bin/ps\""), "{}", emitted.text);
        // cat's identical path wins over the renamed copy.
        assert!(emitted.text.contains("from = \"amd64/bin/cat\""), "{}", emitted.text);
        // zzz has no identical path; its basename matches build/b/zzz.
        assert!(emitted.text.contains("from = \"build/b/zzz\""), "{}", emitted.text);
        // The emitted manifest parses.
        parse_manifest(&emitted.text).unwrap();
    }

    /// A reference file with no matching tree bytes becomes an UNRESOLVED
    /// generated entry with a why-comment, and parse_manifest rejects it.
    #[test]
    fn emit_manifest_marks_unmatched_files_unresolved_and_rejection_is_named() {
        let scratch = Scratch::new("emit-unresolved");
        let tree = tree_with(&scratch, &[("amd64/bin/ps", b"ps-bytes")]);
        let sha_ps = sha256_file(&tree.join("amd64/bin/ps")).unwrap();
        let reference = parse_reference_members(&format!(
            "amd64/bin/ps file 775 8 {sha_ps}\namd64/bin/gone file 775 3 feedface\n"
        ))
        .unwrap();
        let emitted = emit_manifest(&reference, &tree, "amd64", "t").unwrap();
        assert_eq!(emitted.unresolved, vec!["amd64/bin/gone".to_string()]);
        assert!(emitted.text.contains("# UNRESOLVED: no tree file matches sha256 feedface"), "{}", emitted.text);
        assert!(emitted.text.contains("generator = \"UNRESOLVED\""), "{}", emitted.text);
        let err = parse_manifest(&emitted.text).unwrap_err().to_string();
        assert!(err.contains("IMAGE-GENERATOR"), "{err}");
    }

    /// Reference dirs map to `[[dir]]` entries; an opaque reference hash is
    /// an explicit UNRESOLVED with its reason.
    #[test]
    fn emit_manifest_maps_dirs_and_flags_opaque_hashes() {
        let scratch = Scratch::new("emit-dirs");
        let tree = tree_with(&scratch, &[("amd64/bin/ps", b"ps-bytes")]);
        let reference =
            parse_reference_members("proc dir 755 - -\nadm/auth file 600 32 opaque\n").unwrap();
        let emitted = emit_manifest(&reference, &tree, "arm64", "t").unwrap();
        assert!(emitted.text.contains("[[dir]]\npath = \"/proc\""), "{}", emitted.text);
        assert!(emitted.text.contains("no content sha256"), "{}", emitted.text);
        assert_eq!(emitted.unresolved, vec!["adm/auth".to_string()]);
    }

    /// Write an executable shell script (the fake generators and mkpaqfs).
    fn write_script(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The fake authdomain generator: `-o` writes reference-sized artifacts
    /// and a per-script counter's password, `-i` prints (or omits) the
    /// authdom token, `-V` accepts or refuses the pairing.
    fn fake_authdomain_gen(scratch: &Scratch, info_authdom: bool, verify_ok: bool) -> PathBuf {
        let info = if info_authdom {
            "printf 'label: DEMO\\nauthid: bootes\\nauthdom: DEMO-harvey\\nusers: 3\\n'"
        } else {
            "printf 'label: DEMO\\nauthid: bootes\\nusers: 3\\n'"
        };
        let verify = if verify_ok {
            "test -s \"$dir/nvram\" && test -s \"$dir/keys\" && test -s \"$dir/manifest\" && test -s \"$dir/ndb-auth\"\n    printf 'verify: OK dir=%s label=DEMO users=3\\n' \"$dir\""
        } else {
            "printf 'verify: REFUSED dir=%s\\n' \"$dir\" >&2\n    exit 1"
        };
        let path = scratch.0.join("fake-authdomain-gen");
        let text = format!(
            r#"#!/bin/sh
set -eu
mode=$1
dir=$2
fill() {{ n=$1; c=$2; f=$3; : > "$f"; i=0; while [ $i -lt $n ]; do printf '%s' "$c" >> "$f"; i=$((i+1)); done; }}
case "$mode" in
  -o)
    mkdir -p "$dir"
    n=$(cat "$(dirname "$0")/counter" 2>/dev/null || echo 0); n=$((n+1)); printf '%s\n' "$n" > "$(dirname "$0")/counter"
    pw="FAKEPW12345$n"
    fill 112 N "$dir/nvram"
    fill 227 K "$dir/keys"
    fill 165 M "$dir/manifest"
    fill 86 D "$dir/ndb-auth"
    printf '%s\n' "$pw" > "$dir/feed"
    printf 'user=norbert\npassword=%s\n' "$pw" > "$dir/auth-creds"
    printf 'user=bootes\npassword=%s\n' "$pw" > "$dir/authid-creds"
    printf 'authdomain-gen: generated %s: label=DEMO authdom=DEMO-harvey authid=bootes users=3\n' "$dir"
    ;;
  -i)
    {info}
    ;;
  -V)
    {verify}
    ;;
  *) exit 2 ;;
esac
"#
        );
        write_script(&path, &text);
        path
    }

    /// A fake mkpaqfs: records a small `.paq` so the bake step succeeds.
    fn fake_mkpaqfs(scratch: &Scratch) -> PathBuf {
        let path = scratch.0.join("fake-mkpaqfs");
        write_script(
            &path,
            "#!/bin/sh\nset -eu\nout=\nstage=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=$2; shift 2;; *) stage=$1; shift;; esac; done\ntest -n \"$out\" && test -d \"$stage\"\nprintf 'fake-paq\\n' > \"$out\"\n",
        );
        path
    }

    /// A tree with the ndb template and the netaddr seam the ndb-template
    /// generator reads.
    fn generator_tree(scratch: &Scratch) -> PathBuf {
        let tree = scratch.0.join("tree");
        let template = tree.join("build/x86_64/root-tree/lib/ndb/local.template");
        fs::create_dir_all(template.parent().unwrap()).unwrap();
        fs::write(
            &template,
            "ip=@GUESTV4@ sys=harvey dom=harvey.local ether=@ETHER@\nipmask=@MASKV4@\nipgw=@GWV4@\nipnet=harveynet ipmask=@MASKV4@ ipgw=@GWV4@ authdom=@AUTHDOM@ auth=127.0.0.1\n",
        )
        .unwrap();
        fs::write(
            tree.join("build/x86_64/root-tree/lib/netaddr.rc"),
            "slirp_guestv4=10.0.2.15\nslirp_maskv4=255.255.255.0\nslirp_gwv4=10.0.2.2\nether=52:54:00:12:34:56\n",
        )
        .unwrap();
        tree
    }

    /// The cpu-shaped generator manifest: the five authdomain artifacts and
    /// the composed ndb local.
    fn generator_manifest(append: Option<&str>) -> String {
        let append = match append {
            Some(line) => format!("append = \"{line}\"\n"),
            None => String::new(),
        };
        format!(
            r#"schema = 1
arch = "amd64"
image = "cpu"
legacy_auth = true

[[file]]
path = "/adm/nvram"
source = "generated"
generator = "authdomain"
from = "nvram"
mode = "0600"

[[file]]
path = "/adm/keys"
source = "generated"
generator = "authdomain"
from = "keys"
mode = "0600"

[[file]]
path = "/adm/domain.manifest"
source = "generated"
generator = "authdomain"
from = "manifest"
mode = "0644"

[[file]]
path = "/lib/ndb/auth"
source = "generated"
generator = "authdomain"
from = "ndb-auth"
mode = "0644"

[[file]]
path = "/boot/authid-creds.txt"
source = "generated"
generator = "authdomain"
from = "authid-creds"
mode = "0444"

[[file]]
path = "/lib/ndb/local"
source = "generated"
generator = "ndb-template"
from = "build/x86_64/root-tree/lib/ndb/local.template"
seam = "build/x86_64/root-tree/lib/netaddr.rc"
tokens = ["@GUESTV4@", "@MASKV4@", "@GWV4@", "@ETHER@", "@AUTHDOM@"]
{append}mode = "0644"
"#
        )
    }

    /// The services-shaped ndb manifest: no authdomain, the seam's four
    /// tokens, and mkimage §11e2's auth-row strip (`strip` a line literal).
    fn services_ndb_manifest(strip: Option<&str>) -> String {
        let strip = match strip {
            Some(literal) => format!("strip = [\"{literal}\"]\n"),
            None => String::new(),
        };
        format!(
            r#"schema = 1
arch = "amd64"
image = "services"

[[file]]
path = "/lib/ndb/local"
source = "generated"
generator = "ndb-template"
from = "build/x86_64/root-tree/lib/ndb/local.template"
seam = "build/x86_64/root-tree/lib/netaddr.rc"
tokens = ["@GUESTV4@", "@MASKV4@", "@GWV4@", "@ETHER@"]
{strip}mode = "0644"
"#
        )
    }

    /// The services composed local: mkimage §11e2's
    /// `sed "/authdom=@AUTHDOM@/d"` removes the WHOLE ipnet line (the auth
    /// row shares it at the pin), and the four seam tokens substitute.
    const SERVICES_LOCAL: &str = "ip=10.0.2.15 sys=harvey dom=harvey.local ether=52:54:00:12:34:56\nipmask=255.255.255.0\nipgw=10.0.2.2\n";

    /// Assemble the generator manifest into `scratch/out`.
    fn assemble_generator_image(
        scratch: &Scratch,
        tree: &Path,
        manifest: &str,
        generator: Option<&Path>,
        log: &mut Vec<u8>,
    ) -> Result<Assembled> {
        let manifest_path = scratch.0.join("cpu.toml");
        fs::write(&manifest_path, manifest).unwrap();
        let mkpaqfs = fake_mkpaqfs(scratch);
        assemble_checked_with(
            &manifest_path,
            tree,
            std::slice::from_ref(&tree.to_path_buf()),
            tree,
            &scratch.0.join("out"),
            &mkpaqfs,
            generator,
            log,
        )
    }

    /// The composed cpu ndb local (all five tokens substituted, no row).
    const COMPOSED_LOCAL: &str = "ip=10.0.2.15 sys=harvey dom=harvey.local ether=52:54:00:12:34:56\nipmask=255.255.255.0\nipgw=10.0.2.2\nipnet=harveynet ipmask=255.255.255.0 ipgw=10.0.2.2 authdom=DEMO-harvey auth=127.0.0.1\n";

    #[test]
    fn authdomain_stages_homes_writes_0600_creds_and_never_logs_the_password() {
        let scratch = Scratch::new("authdomain-stage");
        let tree = generator_tree(&scratch);
        let generator = fake_authdomain_gen(&scratch, true, true);
        let mut log = Vec::new();
        assemble_generator_image(
            &scratch,
            &tree,
            &generator_manifest(None),
            Some(&generator),
            &mut log,
        )
        .unwrap();

        let stage = scratch.0.join("out/cpu.stage");
        assert_eq!(fs::read(stage.join("adm/nvram")).unwrap(), vec![b'N'; 112]);
        assert_eq!(fs::read(stage.join("adm/keys")).unwrap(), vec![b'K'; 227]);
        assert_eq!(fs::read(stage.join("adm/domain.manifest")).unwrap(), vec![b'M'; 165]);
        assert_eq!(fs::read(stage.join("lib/ndb/auth")).unwrap(), vec![b'D'; 86]);
        assert_eq!(
            fs::read(stage.join("boot/authid-creds.txt")).unwrap(),
            b"user=bootes\npassword=FAKEPW123451\n"
        );
        for (rel, mode) in [
            ("adm/nvram", 0o600),
            ("adm/keys", 0o600),
            ("adm/domain.manifest", 0o644),
            ("lib/ndb/auth", 0o644),
            ("boot/authid-creds.txt", 0o444),
        ] {
            assert_eq!(
                fs::metadata(stage.join(rel)).unwrap().permissions().mode() & 0o777,
                mode,
                "{rel}"
            );
        }
        assert_eq!(fs::read_to_string(stage.join("lib/ndb/local")).unwrap(), COMPOSED_LOCAL);

        let creds_path = scratch.0.join("out/cpu.creds");
        assert_eq!(
            fs::read_to_string(&creds_path).unwrap(),
            "user=norbert\npassword=FAKEPW123451\n"
        );
        assert_eq!(
            fs::metadata(&creds_path).unwrap().permissions().mode() & 0o777,
            0o600,
            "the creds file must be 0600"
        );

        // The per-bake domain and its verify twin are deleted: only the
        // staged copies and the creds file remain under target/.
        assert!(!scratch.0.join("out/cpu.authdom").exists());
        assert!(!scratch.0.join("out/cpu.authdom-verify").exists());

        let log = String::from_utf8(log).unwrap();
        assert!(!log.contains("FAKEPW123451"), "the password leaked into the assembler log: {log}");
        assert!(log.contains("authdomain"), "{log}");
    }

    #[test]
    fn a_second_bake_overwrites_the_creds_with_new_values() {
        let scratch = Scratch::new("authdomain-refresh");
        let tree = generator_tree(&scratch);
        let generator = fake_authdomain_gen(&scratch, true, true);
        let mut log = Vec::new();
        assemble_generator_image(&scratch, &tree, &generator_manifest(None), Some(&generator), &mut log)
            .unwrap();
        let first = fs::read_to_string(scratch.0.join("out/cpu.creds")).unwrap();
        assemble_generator_image(&scratch, &tree, &generator_manifest(None), Some(&generator), &mut log)
            .unwrap();
        let second = fs::read_to_string(scratch.0.join("out/cpu.creds")).unwrap();
        assert!(first.contains("FAKEPW123451"), "{first}");
        assert!(second.contains("FAKEPW123452"), "{second}");
        assert_ne!(first, second);
    }

    #[test]
    fn a_refused_pairing_is_an_image_generator_authdomain_pairing_error() {
        let scratch = Scratch::new("authdomain-refused");
        let tree = generator_tree(&scratch);
        let generator = fake_authdomain_gen(&scratch, true, false);
        let mut log = Vec::new();
        let err = assemble_generator_image(
            &scratch,
            &tree,
            &generator_manifest(None),
            Some(&generator),
            &mut log,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("IMAGE-GENERATOR"), "{err}");
        assert!(err.contains("authdomain-pairing"), "{err}");
        assert!(err.contains("REFUSED"), "{err}");
        assert!(
            !scratch.0.join("out/cpu.creds").exists(),
            "no creds file may exist when the pairing assert refuses"
        );
        let log = String::from_utf8(log).unwrap();
        assert!(!log.contains("FAKEPW123451"), "{log}");
    }

    #[test]
    fn an_info_run_without_an_authdom_token_fails_named() {
        let scratch = Scratch::new("authdomain-no-token");
        let tree = generator_tree(&scratch);
        let generator = fake_authdomain_gen(&scratch, false, true);
        let mut log = Vec::new();
        let err = assemble_generator_image(
            &scratch,
            &tree,
            &generator_manifest(None),
            Some(&generator),
            &mut log,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("IMAGE-GENERATOR"), "{err}");
        assert!(err.contains("authdomain-pairing"), "{err}");
        assert!(err.contains("authdom"), "{err}");
    }

    #[test]
    fn a_generator_manifest_without_r9_authdomain_gen_is_a_named_error() {
        let scratch = Scratch::new("authdomain-unset");
        let tree = generator_tree(&scratch);
        let mut log = Vec::new();
        let err = assemble_generator_image(&scratch, &tree, &generator_manifest(None), None, &mut log)
            .unwrap_err()
            .to_string();
        assert!(err.contains("R9_AUTHDOMAIN_GEN"), "{err}");
    }

    #[test]
    fn ndb_template_substitutes_the_named_tokens_and_appends_the_named_row() {
        let scratch = Scratch::new("ndb-append");
        let tree = generator_tree(&scratch);
        let generator = fake_authdomain_gen(&scratch, true, true);
        let mut log = Vec::new();
        assemble_generator_image(
            &scratch,
            &tree,
            &generator_manifest(Some("tcp=ticket port=567")),
            Some(&generator),
            &mut log,
        )
        .unwrap();
        let local = fs::read_to_string(scratch.0.join("out/cpu.stage/lib/ndb/local")).unwrap();
        assert_eq!(local, format!("{COMPOSED_LOCAL}tcp=ticket port=567\n"));
    }

    #[test]
    fn ndb_template_rejects_an_unsubstituted_token() {
        let scratch = Scratch::new("ndb-leftover");
        let tree = generator_tree(&scratch);
        let template = tree.join("build/x86_64/root-tree/lib/ndb/local.template");
        let mut text = fs::read_to_string(&template).unwrap();
        text.push_str("extra=@BOGUS@\n");
        fs::write(&template, text).unwrap();
        let generator = fake_authdomain_gen(&scratch, true, true);
        let mut log = Vec::new();
        let err = assemble_generator_image(
            &scratch,
            &tree,
            &generator_manifest(None),
            Some(&generator),
            &mut log,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unsubstituted"), "{err}");
        assert!(err.contains("@BOGUS@"), "{err}");
    }

    #[test]
    fn ndb_template_rejects_a_named_token_with_no_value_source() {
        let scratch = Scratch::new("ndb-nosource");
        let tree = generator_tree(&scratch);
        let template = tree.join("build/x86_64/root-tree/lib/ndb/local.template");
        let mut text = fs::read_to_string(&template).unwrap();
        text.push_str("extra=@BOGUS@\n");
        fs::write(&template, text).unwrap();
        let manifest = generator_manifest(None)
            .replace("\"@AUTHDOM@\"", "\"@AUTHDOM@\", \"@BOGUS@\"");
        let generator = fake_authdomain_gen(&scratch, true, true);
        let mut log = Vec::new();
        let err = assemble_generator_image(&scratch, &tree, &manifest, Some(&generator), &mut log)
            .unwrap_err()
            .to_string();
        assert!(err.contains("@BOGUS@"), "{err}");
        assert!(err.contains("no value source"), "{err}");
    }

    #[test]
    fn ndb_template_strips_the_named_rows_and_substitutes_the_seam_values() {
        let scratch = Scratch::new("ndb-strip");
        let tree = generator_tree(&scratch);
        let mut log = Vec::new();
        assemble_generator_image(
            &scratch,
            &tree,
            &services_ndb_manifest(Some("authdom=@AUTHDOM@")),
            None,
            &mut log,
        )
        .unwrap();
        let local = fs::read_to_string(scratch.0.join("out/services.stage/lib/ndb/local")).unwrap();
        assert_eq!(local, SERVICES_LOCAL);
        assert!(!local.contains("authdom="), "{local}");
        assert!(!local.contains('@'), "{local}");
    }

    #[test]
    fn ndb_template_strip_that_matches_no_line_is_an_image_generator_error() {
        let scratch = Scratch::new("ndb-strip-miss");
        let tree = generator_tree(&scratch);
        let mut log = Vec::new();
        let err = assemble_generator_image(
            &scratch,
            &tree,
            &services_ndb_manifest(Some("authdom=@NO-SUCH-ROW@")),
            None,
            &mut log,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("IMAGE-GENERATOR"), "{err}");
        assert!(err.contains("strip"), "{err}");
        assert!(err.contains("authdom=@NO-SUCH-ROW@"), "{err}");
    }

    #[test]
    fn ndb_template_missing_seam_key_names_the_key() {
        let scratch = Scratch::new("ndb-seam-miss");
        let tree = generator_tree(&scratch);
        let seam = tree.join("build/x86_64/root-tree/lib/netaddr.rc");
        let text = fs::read_to_string(&seam)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with("slirp_guestv4="))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&seam, format!("{text}\n")).unwrap();
        let mut log = Vec::new();
        let err = assemble_generator_image(
            &scratch,
            &tree,
            &services_ndb_manifest(Some("authdom=@AUTHDOM@")),
            None,
            &mut log,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("IMAGE-GENERATOR"), "{err}");
        assert!(err.contains("slirp_guestv4"), "{err}");
        assert!(err.contains("@GUESTV4@"), "{err}");
    }

    #[test]
    fn generated_entries_require_their_per_generator_fields() {
        let no_from = generator_manifest(None).replace("from = \"nvram\"\n", "");
        let err = parse_manifest(&no_from).unwrap_err().to_string();
        assert!(err.contains("requires `from`"), "{err}");

        let no_tokens = generator_manifest(None).replace(
            "tokens = [\"@GUESTV4@\", \"@MASKV4@\", \"@GWV4@\", \"@ETHER@\", \"@AUTHDOM@\"]\n",
            "",
        );
        let err = parse_manifest(&no_tokens).unwrap_err().to_string();
        assert!(err.contains("tokens"), "{err}");

        let no_seam = generator_manifest(None)
            .replace("seam = \"build/x86_64/root-tree/lib/netaddr.rc\"\n", "");
        let err = parse_manifest(&no_seam).unwrap_err().to_string();
        assert!(err.contains("seam"), "{err}");
    }

    /// The listed amd64 images need no tree-relative sources. The library audit still
    /// does.
    #[test]
    fn the_migrated_amd64_manifests_carry_no_harvey_sources() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("manifests/amd64");
        for name in [
            "chain", "churn", "cpu", "largemem", "marker", "mempressure", "net", "services",
            "smpstress", "substrate", "suite", "tier",
        ] {
            let text = fs::read_to_string(root.join(format!("{name}.toml"))).unwrap();
            let manifest = parse_manifest(&text).unwrap();
            assert!(!uses_harvey_tree(&manifest), "{name}.toml still resolves a Harvey tree");
        }
        // The audit-only library table keeps its provenance rows; it is
        // never assembled as an image.
        let text = fs::read_to_string(root.join("libraries.toml")).unwrap();
        let manifest = parse_manifest(&text).unwrap();
        assert!(uses_harvey_tree(&manifest), "libraries.toml keeps the audit rows");
    }

    /// A workspace-only manifest stages, bakes and member-lists with no
    /// Harvey tree passed at all (RETIRE-04).
    #[test]
    fn a_workspace_only_manifest_assembles_without_a_harvey_tree() {
        let scratch = Scratch::new("workspace-only");
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(workspace.join("fixtures")).unwrap();
        fs::write(workspace.join("fixtures/hello.rc"), b"echo hello\n").unwrap();
        let manifest = "\
schema = 1
arch = \"amd64\"
image = \"t\"

[[file]]
path = \"/hello.rc\"
source = \"workspace\"
from = \"fixtures/hello.rc\"
mode = \"0644\"
";
        let manifest_path = workspace.join("t.toml");
        fs::write(&manifest_path, manifest).unwrap();
        let mkpaqfs = fake_mkpaqfs(&scratch);
        let mut log = Vec::new();
        let assembled = assemble_checked_with_tree(
            &manifest_path,
            None,
            &[],
            &workspace,
            &scratch.0.join("out"),
            &mkpaqfs,
            None,
            &mut log,
        )
        .expect("a workspace-only manifest needs no Harvey tree");
        assert_eq!(assembled.members.len(), 1);
        assert_eq!(assembled.r9_members, vec!["hello.rc".to_string()]);
        assert_eq!(
            fs::read(assembled.stage_dir.join("hello.rc")).unwrap(),
            b"echo hello\n"
        );
    }

    /// `template_source` belongs only to a generator = "ndb-template" entry
    /// and names one of the two file-carrying roots.
    #[test]
    fn template_source_is_validated() {
        let stray = sample_manifest().replace(
            "from = \"build/aarch64/smoke-out/init\"\n",
            "from = \"build/aarch64/smoke-out/init\"\ntemplate_source = \"workspace\"\n",
        );
        let err = parse_manifest(&stray).unwrap_err().to_string();
        assert!(err.contains("template_source"), "{err}");

        let bad = generator_manifest(None)
            .replace("generator = \"ndb-template\"\n", "generator = \"ndb-template\"\ntemplate_source = \"rust\"\n");
        let err = parse_manifest(&bad).unwrap_err().to_string();
        assert!(err.contains("template_source"), "{err}");
    }
}
