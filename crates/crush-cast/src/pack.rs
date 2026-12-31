//! Machine-readable pack format for CAST programs (EXO-176).
//!
//! CAST is dual-format, mirroring the CASM `Format` story one layer below:
//!
//! - **JSON** (`.cast.json`) — the canonical authoring/debug form. Pretty-printed,
//!   language-neutral, what `examples/cast/` and the cookbook are written in.
//! - **Binary** (`.castb`) — CBOR via `cbor4ii` (the one binary codec family
//!   across the stack — the mesh wire codec already uses it). The encoding is
//!   exactly the serde derivation of the existing types; there is no custom
//!   header or magic. Format selection on load is by file extension
//!   (`.castb` or `.cbor` ⇒ Binary, anything else ⇒ JSON) via
//!   [`Format::from_path`], with the explicit [`Format`] argument API
//!   underneath for callers that know what they hold.
//!
//! Both load paths fail closed on an incompatible `cast_version`:
//! [`Program::deserialize`] always runs [`Program::check_version`], which
//! accepts the **same major** as [`CAST_VERSION`] and a **minor no greater**
//! than its own (the COSM rule), reporting through the unified
//! `crush_errors::VersionMismatch` shape (boundary = `cast`).

use std::path::Path;

use crate::Program;

/// The CAST IR format version this crate supports.
///
/// A reader accepts the same major and a minor no greater than its own; the
/// patch is ignored. A program with a different major, a newer minor or an
/// unparseable `cast_version` is rejected at load time with
/// [`PackError::Version`]. CAST is 0.x and carries no compatibility promise:
/// a change an older reader would silently ignore bumps the minor. Every
/// producer in this repository — the Crush parser, the language walkers, the
/// CLIs — writes exactly this value (#365); `docs/FILE-FORMATS.md` lists them.
///
/// - `0.1.0`: the schema before this rule.
/// - `0.2.0`: the call-meta key `builtin_probe`, which changes which function
///   a module call resolves to.
pub const CAST_VERSION: &str = "0.2.0";

/// Serialization format for CAST programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Human-readable canonical form (`.cast.json`).
    Json,
    /// Compact CBOR binary (`.castb`).
    Binary,
}

impl Format {
    /// Detect format from file extension: `.castb` (the convention) or `.cbor`
    /// map to [`Format::Binary`]; anything else is treated as JSON.
    pub fn from_path(path: &Path) -> Self {
        match path.extension().and_then(|e| e.to_str()) {
            Some("castb") | Some("cbor") => Format::Binary,
            _ => Format::Json,
        }
    }
}

/// Errors from the pack/unpack surface.
#[derive(Debug)]
pub enum PackError {
    /// Encoding failed (either codec).
    Serialization(String),
    /// Decoding failed (either codec).
    Deserialization(String),
    /// `cast_version` is one this reader of [`CAST_VERSION`] cannot load.
    Version(crush_errors::VersionMismatch),
    /// File read/write failed (only from [`Program::save`] / [`Program::load`]).
    Io(String),
}

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Serialization(e) => write!(f, "CAST serialization failed: {}", e),
            Self::Deserialization(e) => write!(f, "CAST deserialization failed: {}", e),
            Self::Version(v) => write!(
                f,
                "{v} (this reader loads CAST with the same major and a minor no greater than {})",
                v.expected
            ),
            Self::Io(e) => write!(f, "CAST file I/O failed: {}", e),
        }
    }
}

impl std::error::Error for PackError {}

impl Program {
    /// Serialize the program to bytes in the given format.
    ///
    /// JSON is pretty-printed (it is the debug/authoring form); Binary is
    /// plain CBOR with no header.
    pub fn serialize(&self, format: Format) -> Result<Vec<u8>, PackError> {
        match format {
            Format::Json => {
                serde_json::to_vec_pretty(self).map_err(|e| PackError::Serialization(e.to_string()))
            }
            Format::Binary => cbor4ii::serde::to_vec(Vec::new(), self)
                .map_err(|e| PackError::Serialization(e.to_string())),
        }
    }

    /// `(major, minor)` of a `MAJOR.MINOR[.PATCH]` version.
    fn major_minor(version: &str) -> Option<(u64, u64)> {
        let mut parts = version.split('.').map(|p| p.parse::<u64>().ok());
        let (major, minor) = (parts.next()??, parts.next()??);
        let patch_ok = parts.next().is_none_or(|patch| patch.is_some());
        (patch_ok && parts.next().is_none()).then_some((major, minor))
    }

    /// Load-time CAST version gate (EXO-176).
    ///
    /// Accepts a `cast_version` with [`CAST_VERSION`]'s major and a minor no
    /// greater than its minor; anything else, or an unparseable version, is
    /// rejected with [`PackError::Version`] carrying the unified
    /// `crush_errors::VersionMismatch` (boundary = `cast`).
    pub fn check_version(&self) -> Result<(), PackError> {
        match (
            Self::major_minor(&self.cast_version),
            Self::major_minor(CAST_VERSION),
        ) {
            (Some((major, minor)), Some((own_major, own_minor)))
                if major == own_major && minor <= own_minor =>
            {
                Ok(())
            }
            _ => Err(PackError::Version(crush_errors::VersionMismatch::cast(
                CAST_VERSION,
                self.cast_version.clone(),
            ))),
        }
    }

    /// Deserialize a program from bytes.
    ///
    /// Enforces the [`check_version`](Self::check_version) gate after parsing
    /// so every load path (JSON or Binary) fails closed on an incompatible
    /// `cast_version`.
    pub fn deserialize(data: &[u8], format: Format) -> Result<Self, PackError> {
        let program: Self = match format {
            Format::Json => serde_json::from_slice(data)
                .map_err(|e| PackError::Deserialization(e.to_string()))?,
            Format::Binary => cbor4ii::serde::from_slice(data)
                .map_err(|e| PackError::Deserialization(e.to_string()))?,
        };
        program.check_version()?;
        Ok(program)
    }

    /// Save the program to a file (format detected from extension).
    pub fn save(&self, path: &Path) -> Result<(), PackError> {
        let data = self.serialize(Format::from_path(path))?;
        std::fs::write(path, data).map_err(|e| PackError::Io(e.to_string()))
    }

    /// Load a program from a file (format detected from extension).
    ///
    /// Runs the version gate on every load, same as [`Self::deserialize`].
    pub fn load(path: &Path) -> Result<Self, PackError> {
        let data = std::fs::read(path).map_err(|e| PackError::Io(e.to_string()))?;
        Self::deserialize(&data, Format::from_path(path))
    }
}
