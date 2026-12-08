//! Neutral identities shared by every compiler path: content hashes, package
//! identities and definition paths (PROG-1, PROG-5). Nothing here knows syntax,
//! types or lowered code, so old and new front ends, storage and native code can
//! name the same definition without depending on each other.

#[cfg(unix)]
pub mod cgroup;

pub mod binding;
pub mod darwin_abi;
pub mod dev_diag;
pub mod dir_port;
pub mod embed;
pub mod encoding;
pub mod foreign_settings;
pub mod hex;
pub mod hirsel_version;
pub mod host_op;
pub mod ice;
pub mod jcs;
pub mod launch;
#[cfg(unix)]
pub mod law_report;
pub mod module_build;
#[allow(non_upper_case_globals)]
pub mod native_import;
pub mod path_error;
pub mod prof_job;
pub mod prof_settings;
pub mod published;
pub mod relocate;
pub mod replay_output;
pub mod setting;
pub mod work_steps;

#[cfg(test)]
hirsel_guard::install!();

use sha2::{Digest, Sha256};

/// Effective code generation policy. The discriminants are the native LLVM bridge ABI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum CodegenProfile {
    #[default]
    Dev = 0,
    Speed = 1,
    Size = 2,
}

impl CodegenProfile {
    pub fn optimized(self) -> bool {
        self != Self::Dev
    }

    pub fn native_default(release: bool) -> Self {
        if release { Self::Speed } else { Self::Dev }
    }
}

impl std::str::FromStr for CodegenProfile {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "speed" => Ok(Self::Speed),
            "size" => Ok(Self::Size),
            _ => Err("--opt-goal expects speed or size"),
        }
    }
}

/// Version byte of PROG-9 code identities.
pub const CODE_IDENTITY_VERSION: u8 = 3;

/// Thread pin declaration of a native foreign module (FFI-2, FFI-7).
/// Encoded as one byte in canonical package content `C`, the foreign leaf,
/// FFI-9's archive-set digest, and `OsConfig::foreign_pins`.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[repr(u8)]
pub enum ForeignThread {
    #[default]
    Any = 0,
    Own = 1,
    Initial = 2,
}

impl ForeignThread {
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Any),
            1 => Some(Self::Own),
            2 => Some(Self::Initial),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Own => "own",
            Self::Initial => "initial",
        }
    }
}

/// SHA-256 of raw bytes, for pins that name the exact contents of a file.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Sha256Digest(pub [u8; 32]);

impl Sha256Digest {
    /// Parse exactly 64 lowercase hexadecimal digits.
    pub fn parse(hex: &str) -> Option<Self> {
        hex::decode_lower_32(hex).map(Self)
    }
}

/// Stable SHA-256 digest of domain-separated, length-framed inputs (PROG-5).
#[derive(
    serde::Serialize,
    serde::Deserialize,
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Hash,
    Ord,
    PartialOrd,
)]
pub struct ContentHash(pub [u8; 32]);

impl std::fmt::LowerHex for ContentHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        hex::write(&self.0, f)
    }
}

impl std::fmt::Display for ContentHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::LowerHex::fmt(self, f)
    }
}

impl ContentHash {
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self::of_parts("hirsel.text.v1", [bytes])
    }
    /// Hash one length-framed canonical stream without retaining encoded bytes.
    /// The caller supplies its exact length; a short or long stream is refused.
    pub fn of_stream(
        domain: &str,
        length: u64,
        emit: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>,
    ) -> std::io::Result<Self> {
        struct Stream {
            hash: Sha256,
            remaining: u64,
        }
        impl std::io::Write for Stream {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.remaining = self
                    .remaining
                    .checked_sub(bytes.len() as u64)
                    .ok_or_else(|| std::io::Error::other("hash stream exceeds its length"))?;
                self.hash.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut hash = Sha256::new();
        hash.update((domain.len() as u64).to_le_bytes());
        hash.update(domain.as_bytes());
        hash.update(length.to_le_bytes());
        let mut stream = Stream {
            hash,
            remaining: length,
        };
        emit(&mut stream)?;
        if stream.remaining != 0 {
            return Err(std::io::Error::other(
                "hash stream is shorter than its length",
            ));
        }
        Ok(Self(stream.hash.finalize().into()))
    }
    /// Hash length-framed parts supplied directly to one streaming hasher.
    ///
    /// `part_with` is for a logical part whose bytes are naturally produced in
    /// several borrowed chunks. It keeps the same framing as `of_parts` without
    /// requiring a temporary concatenation buffer.
    #[inline]
    pub fn of_parts_stream(
        domain: &str,
        emit: impl FnOnce(&mut PartsHasher) -> std::io::Result<()>,
    ) -> std::io::Result<Self> {
        let mut hasher = PartsHasher {
            hash: Sha256::new(),
        };
        hasher.part(domain.as_bytes());
        emit(&mut hasher)?;
        Ok(Self(hasher.hash.finalize().into()))
    }

    pub fn of_parts<'a>(domain: &'a str, parts: impl IntoIterator<Item = &'a [u8]>) -> Self {
        Self::of_parts_stream(domain, |hasher| {
            for part in parts {
                hasher.part(part);
            }
            Ok(())
        })
        .expect("content hash stream")
    }
}

/// Builder for the length-framed parts consumed by [`ContentHash::of_parts_stream`].
pub struct PartsHasher {
    hash: Sha256,
}

impl PartsHasher {
    #[inline]
    fn part(&mut self, bytes: &[u8]) {
        self.hash.update((bytes.len() as u64).to_le_bytes());
        self.hash.update(bytes);
    }

    #[inline]
    pub fn part_byte_slice(&mut self, first: u8, rest: &[u8]) {
        let length = (rest.len() + 1) as u64;
        self.hash.update(length.to_le_bytes());
        self.hash.update([first]);
        self.hash.update(rest);
    }

    /// Append parts already framed as [`Self::part_byte_slice`] frames them:
    /// each a little-endian `u64` length, a first byte and the rest. A syntax
    /// tree's canonical token stream is framed this way.
    #[inline]
    pub fn framed_parts(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
    }

    #[inline]
    pub fn part_with(
        &mut self,
        length: u64,
        emit: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.hash.update(length.to_le_bytes());
        let mut writer = PartWriter {
            hash: &mut self.hash,
            remaining: length,
        };
        emit(&mut writer)?;
        if writer.remaining != 0 {
            return Err(std::io::Error::other("content hash part is short"));
        }
        Ok(())
    }
}

struct PartWriter<'a> {
    hash: &'a mut Sha256,
    remaining: u64,
}

impl std::io::Write for PartWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.remaining = self
            .remaining
            .checked_sub(bytes.len() as u64)
            .ok_or_else(|| std::io::Error::other("content hash part is long"))?;
        self.hash.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// Package identity includes version; package names alone do not identify types (PROG-1).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct PackageId {
    pub name: String,
    pub version: String,
}
pub mod source;
impl PackageId {
    pub fn v1(name: &str) -> Self {
        Self {
            name: name.into(),
            version: "1".into(),
        }
    }

    /// Match only the package name, preserving callers that ignore versions.
    #[inline]
    pub fn name_is(&self, name: &str) -> bool {
        self.name == name
    }

    /// Match the exact package name and version.
    #[inline]
    pub fn package_is(&self, name: &str, version: &str) -> bool {
        self.name_is(name) && self.version == version
    }

    /// The toolchain's runner package, which alone binds the private launch
    /// transport and reads the place-only launch words (launch.md, "Private
    /// prefix"). `supplied_by_toolchain` is where the package came from: a
    /// package a manifest or archive names `runner@1` is not the runner.
    pub fn is_toolchain_runner(&self, supplied_by_toolchain: bool) -> bool {
        supplied_by_toolchain && self.package_is("runner", "1")
    }

    /// The toolchain's Telemetry Unit, whose entry alone may declare a
    /// `TelemetrySource` (CAP-11). A package a manifest or archive names
    /// `telemetry@1` is not the unit.
    pub fn is_toolchain_telemetry(&self, supplied_by_toolchain: bool) -> bool {
        supplied_by_toolchain && self.package_is("telemetry", "1")
    }
}
/// Canonical name; module components come from the definition manifest, not files (PROG-1).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct ItemPath {
    pub package: PackageId,
    pub modules: Vec<String>,
    pub name: String,
}
impl ItemPath {
    /// The toolchain Runner functions where a Place's registry meets its schema.
    pub fn is_toolchain_registration(&self, supplied_by_toolchain: bool) -> bool {
        self.package.is_toolchain_runner(supplied_by_toolchain)
            && self.modules == ["runner"]
            && matches!(
                self.name.as_str(),
                "describe_response" | "head_prepare_registered"
            )
    }
}
/// Stable definition identity, unaffected by source positions, hashes or intern order (PROG-5).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct DefPath(pub std::sync::Arc<ItemPath>);
impl From<ItemPath> for DefPath {
    fn from(item: ItemPath) -> Self {
        Self(std::sync::Arc::new(item))
    }
}
impl DefPath {
    /// Detach a shared path before deriving a new definition name.
    pub fn item_mut(&mut self) -> &mut ItemPath {
        std::sync::Arc::make_mut(&mut self.0)
    }

    /// The reserved core@1 identity, with dot-separated module and item names.
    pub fn core(name: &str) -> Self {
        let mut modules: Vec<_> = name.split('.').map(str::to_owned).collect();
        let name = modules.pop().expect("core name");
        Self::from(ItemPath {
            package: PackageId {
                name: "core".into(),
                version: "1".into(),
            },
            modules,
            name,
        })
    }
    /// Compare a core@1 identity without constructing or allocating a path.
    #[inline]
    pub fn is_core(&self, name: &str) -> bool {
        if !self.package_is("core", "1") {
            return false;
        }
        let Some(prefix) = name.strip_suffix(self.0.name.as_str()) else {
            return false;
        };
        if self.0.name.contains('.') {
            return false;
        }
        match self.0.modules.as_slice() {
            [] => prefix.is_empty(),
            [m] => !m.contains('.') && prefix.strip_suffix('.') == Some(m.as_str()),
            modules => prefix
                .strip_suffix('.')
                .is_some_and(|rest| modules.iter().map(String::as_str).eq(rest.split('.'))),
        }
    }
    /// Match a complete package identity, independent of modules and item name.
    #[inline]
    pub fn package_is(&self, name: &str, version: &str) -> bool {
        self.0.package.package_is(name, version)
    }
    /// Write the canonical spelling directly to an existing text buffer.
    pub fn write_to(&self, out: &mut impl std::fmt::Write) -> std::fmt::Result {
        let item = &self.0;
        out.write_str(&item.package.name)?;
        out.write_str("@")?;
        out.write_str(&item.package.version)?;
        for part in item.modules.iter().chain(std::iter::once(&item.name)) {
            out.write_str("/")?;
            out.write_str(part)?;
        }
        Ok(())
    }
    /// The path a full versioned spelling `package@version/module/.../name` names: the
    /// inverse of `Display`. A package name never contains `@` but may contain `/`
    /// (`acme.dev/json`), so the spelling splits at its first `@` (PROG-1).
    pub fn from_full(path: &str) -> Option<Self> {
        let (name, rest) = path.split_once('@')?;
        let mut parts = rest.split('/');
        let version = parts.next()?;
        let mut modules: Vec<String> = parts.map(str::to_owned).collect();
        let item = modules.pop()?;
        Some(Self::from(ItemPath {
            package: PackageId {
                name: name.into(),
                version: version.into(),
            },
            modules,
            name: item,
        }))
    }
    /// PROG-9's definition text, shared by PROG-10's instance encoding.
    pub fn definition_identity_len(&self) -> usize {
        fn escaped_len(part: &str) -> usize {
            part.as_bytes()
                .iter()
                .map(|&b| {
                    if b.is_ascii_alphanumeric() || b == b'_' {
                        1
                    } else {
                        3
                    }
                })
                .sum()
        }
        let path = &self.0;
        let mut len = escaped_len(&path.package.name) + 1 + path.package.version.len();
        for component in path.modules.iter().chain(std::iter::once(&path.name)) {
            len += 1 + escaped_len(component);
        }
        len
    }

    pub fn write_definition_identity(&self, mut write: impl FnMut(&[u8])) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        fn escape(part: &str, write: &mut impl FnMut(&[u8])) {
            let bytes = part.as_bytes();
            let mut start = 0;
            for (i, &byte) in bytes.iter().enumerate() {
                if byte.is_ascii_alphanumeric() || byte == b'_' {
                    continue;
                }
                if start < i {
                    write(&bytes[start..i]);
                }
                write(&[b'%', HEX[(byte >> 4) as usize], HEX[(byte & 0x0f) as usize]]);
                start = i + 1;
            }
            if start < bytes.len() {
                write(&bytes[start..]);
            }
        }
        let path = &self.0;
        escape(&path.package.name, &mut write);
        write(b"@");
        write(path.package.version.as_bytes());
        for component in path.modules.iter().chain(std::iter::once(&path.name)) {
            write(b"/");
            escape(component, &mut write);
        }
    }

    pub fn definition_identity(&self) -> String {
        let mut bytes = Vec::with_capacity(self.definition_identity_len());
        self.write_definition_identity(|chunk| bytes.extend_from_slice(chunk));
        String::from_utf8(bytes).expect("escaped definition identity is ASCII")
    }

    pub fn fingerprint(&self) -> ContentHash {
        let p = &self.0;
        let parts = std::iter::once(p.package.name.as_bytes())
            .chain(std::iter::once(p.package.version.as_bytes()))
            .chain(p.modules.iter().map(String::as_bytes))
            .chain(std::iter::once(p.name.as_bytes()));
        ContentHash::of_parts("hirsel.defpath.v1", parts)
    }
}
/// The canonical definition spelling used by semantic entries and proof exports.
impl std::fmt::Display for DefPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.write_to(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    #[test]
    fn canonical_spelling_appends_and_propagates_sink_refusal() {
        let path = DefPath::from(ItemPath {
            package: PackageId {
                name: "app".into(),
                version: "2".into(),
            },
            modules: vec!["outer".into(), "inner".into()],
            name: "item".into(),
        });
        let expected = "app@2/outer/inner/item";
        let mut text = "prefix:".to_owned();
        path.write_to(&mut text).unwrap();
        assert_eq!(text, format!("prefix:{expected}"));
        assert_eq!(path.to_string(), expected);
        struct Refuse;
        impl Write for Refuse {
            fn write_str(&mut self, _: &str) -> std::fmt::Result {
                Err(std::fmt::Error)
            }
        }
        assert!(path.write_to(&mut Refuse).is_err());
        assert!(write!(&mut Refuse, "{path}").is_err());
    }

    /// PROG-1 and PROG-9 for scoped names: the spelling splits at the first `@`, two
    /// scopes with one `NAME` stay two identities, and PROG-9 escapes the whole name
    /// as one component (the spec's `acme%2Edev%2Fjson@1`).
    #[test]
    fn scoped_names_round_trip_and_escape_as_one_component() {
        let path = |name: &str| {
            DefPath::from(ItemPath {
                package: PackageId {
                    name: name.into(),
                    version: "1".into(),
                },
                modules: vec!["api".into()],
                name: "A".into(),
            })
        };
        for (name, full, identity) in [
            (
                "acme.dev/json",
                "acme.dev/json@1/api/A",
                "acme%2Edev%2Fjson@1/api/A",
            ),
            (
                "a.test/json",
                "a.test/json@1/api/A",
                "a%2Etest%2Fjson@1/api/A",
            ),
            (
                "b.test/json",
                "b.test/json@1/api/A",
                "b%2Etest%2Fjson@1/api/A",
            ),
            (
                "github.com/acme/json",
                "github.com/acme/json@1/api/A",
                "github%2Ecom%2Facme%2Fjson@1/api/A",
            ),
            ("local/app", "local/app@1/api/A", "local%2Fapp@1/api/A"),
            ("std", "std@1/api/A", "std@1/api/A"),
        ] {
            let p = path(name);
            assert_eq!(p.to_string(), full);
            assert_eq!(DefPath::from_full(full), Some(p.clone()), "{full}");
            assert_eq!(p.definition_identity(), identity);
        }
        assert_ne!(
            path("a.test/json").definition_identity(),
            path("b.test/json").definition_identity()
        );
        assert_ne!(
            path("a.test/json").fingerprint(),
            path("b.test/json").fingerprint()
        );
    }

    #[test]
    fn hex_vectors_and_content_hash_formatting() {
        assert_eq!(hex::encode(&[0x00, 0xab, 0xcd, 0xef]), "00abcdef");
        assert_eq!(hex::decode("00abCDEF"), Some(vec![0x00, 0xab, 0xcd, 0xef]));
        assert_eq!(hex::decode("0"), None);
        assert_eq!(hex::decode("0x"), None);

        let pin = "ab".repeat(32);
        assert_eq!(Sha256Digest::parse(&pin), Some(Sha256Digest([0xab; 32])));
        for invalid in [
            pin.to_uppercase(),
            "ab".repeat(31),
            "ag".repeat(32),
            "é".repeat(32),
        ] {
            assert_eq!(Sha256Digest::parse(&invalid), None);
        }

        let hash = ContentHash([0xab; 32]);
        assert_eq!(hash.to_string(), "ab".repeat(32));
        assert_eq!(format!("{hash:x}"), "ab".repeat(32));
    }

    #[test]
    fn legacy_record_wire_vectors() {
        use serde::{Deserialize, Serialize, de::DeserializeOwned};

        fn expect<T: Serialize + DeserializeOwned + std::fmt::Debug + PartialEq>(
            value: T,
            fixed: &[u8],
            compact: &[u8],
        ) {
            let mut out = Vec::new();
            encoding::write_fixed(&mut out, &value).unwrap();
            assert_eq!(out, fixed);
            assert_eq!(encoding::fixed_size(&value).unwrap(), fixed.len() as u64);
            assert_eq!(encoding::read_fixed::<T>(fixed).unwrap(), value);
            out.clear();
            encoding::write_compact(&mut out, &value).unwrap();
            assert_eq!(out, compact);
            assert_eq!(encoding::read_compact::<T>(compact).unwrap(), value);
        }

        // Values through 250 are their own byte. Tags 251 through 254 name
        // the width of the little-endian payload: 16, 32, 64 or 128 bits.
        for (value, compact) in [
            (250u128, &[250][..]),
            (251, &[251, 251, 0]),
            (65_535, &[251, 255, 255]),
            (65_536, &[252, 0, 0, 1, 0]),
            (4_294_967_295, &[252, 255, 255, 255, 255]),
            (4_294_967_296, &[253, 0, 0, 0, 0, 1, 0, 0, 0]),
            (
                18_446_744_073_709_551_616,
                &[254, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
            ),
        ] {
            expect(value, &value.to_le_bytes(), compact);
        }
        // Single-byte integers are raw. Wider signed integers use zigzag in compact mode.
        expect(
            (255u8, -1i8, -126i16),
            &[255, 255, 130, 255],
            &[255, 255, 251, 251, 0],
        );

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        enum Field {
            Empty,
            Number(u16),
        }
        // Option uses a one-byte tag. The enum index is u32, and Vec length is u64.
        expect(None::<Field>, &[0], &[0]);
        expect(
            Some(Field::Number(251)),
            &[1, 1, 0, 0, 0, 251, 0],
            &[1, 1, 251, 251, 0],
        );
        expect(vec![4u8, 5], &[2, 0, 0, 0, 0, 0, 0, 0, 4, 5], &[2, 4, 5]);

        assert!(encoding::read_compact::<u64>(&[255]).is_err());
        assert!(encoding::read_compact::<u64>(&[251, 251]).is_err());
        assert!(encoding::read_compact::<u16>(&[252, 0, 0, 1, 0]).is_err());
        assert!(encoding::read_fixed::<serde::de::IgnoredAny>(&[]).is_err());
        for error in [
            encoding::read_fixed::<u8>(&[42, 0]).unwrap_err(),
            encoding::read_compact::<u8>(&[42, 0]).unwrap_err(),
        ] {
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "trailing record bytes");
        }
    }
}

/// Identity of the compiler source closure, toolchain pins and bundled inputs,
/// beside the identity its checked images record. The executable supplies both,
/// with the x86_64 Linux link closure its FFI-3 reviews qualify: the shipped kit
/// over its runtime archive, absent from a build without that staged evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompilerIdentity(pub ContentHash, ContentHash, Option<ContentHash>);

impl CompilerIdentity {
    /// A compiler whose checked images record `checker`: the same closure over
    /// the bundle every host shares, without a host's code generator library,
    /// so one image key names the same bytes on every host (PKG §10).
    pub const fn checked_as(compiler: ContentHash, checker: ContentHash) -> Self {
        Self(compiler, checker, None)
    }

    /// A compiler whose checked images record its own identity.
    pub const fn new(compiler: ContentHash) -> Self {
        Self(compiler, compiler, None)
    }

    /// This compiler, shipped with the reviewed x86_64 Linux link closure.
    pub const fn reviewing(self, x86_closure: Option<ContentHash>) -> Self {
        Self(self.0, self.1, x86_closure)
    }

    /// The identity this compiler's checked images record.
    pub const fn checker(self) -> Self {
        Self(self.1, self.1, self.2)
    }

    /// The x86_64 Linux link closure this compiler's FFI-3 reviews qualify.
    pub const fn reviewed_x86_closure(self) -> Option<ContentHash> {
        self.2
    }
}

pub mod sha256;

#[cfg(feature = "cost-profile")]
pub mod cost;
/// Whether an instruction profile ([`cost`]) counts the calling thread: it
/// counts that thread alone. Never, in a production compiler unit.
#[cfg(feature = "cost-profile")]
pub fn cost_profiling() -> bool {
    cost::profiling()
}
#[cfg(not(feature = "cost-profile"))]
pub fn cost_profiling() -> bool {
    false
}

/// A diagnostic scope compiled out of production compiler units.
#[cfg(feature = "cost-profile")]
#[macro_export]
macro_rules! cost_scope {
    ($view:expr, $name:expr) => {
        let _cost_scope = $crate::cost::Scope::enter($view, || ($name).into());
    };
}
#[cfg(not(feature = "cost-profile"))]
#[macro_export]
macro_rules! cost_scope {
    ($view:expr, $name:expr) => {};
}
