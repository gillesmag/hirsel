//! Closed-executable target shell contract, shared with the compiler and
//! verification and independent of both.
//!
//! The target kit supplies a native shell (startup, loader contract, runtime)
//! and its [`TargetShellDescriptor`]. The descriptor's canonical digest is the
//! kit's [`KitInput::TargetShell`] input, so it is bound to the kit inventory
//! the target pin records. A layout plan ([`LayoutGeometry`]) is admitted only
//! by [`validate_target_shell`], before anything is published: every appended
//! segment, patch, unwind anchor and symbol must fit the shell's declared
//! geometry and exact inventories. Symbols are compared as sets, never by
//! their spelling.

use super::{AdmittedKit, Digest, Grant, KitInput, Role, Side, batch::target_tag, digest};
use hirsel_core_layout::Target;
use std::collections::BTreeSet;

/// A half-open byte range `[start, start + len)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    pub start: u64,
    pub len: u64,
}

impl ByteRange {
    /// The exclusive end, or `None` when it overflows.
    pub fn end(self) -> Option<u64> {
        self.start.checked_add(self.len)
    }

    fn overlaps(self, other: ByteRange) -> bool {
        match (self.end(), other.end()) {
            (Some(end), Some(other_end)) => self.start < other_end && other.start < end,
            _ => true,
        }
    }

    fn contains(self, inner: ByteRange) -> bool {
        match (self.end(), inner.end()) {
            (Some(end), Some(inner_end)) => self.start <= inner.start && inner_end <= end,
            _ => false,
        }
    }
}

/// The address and program-header geometry a shell permits for appended
/// application segments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellGeometry {
    /// The most load segments the application may append.
    pub max_load_segments: u16,
    /// Program-header entries the shell reserves for the application's load
    /// segments and its other headers together.
    pub reserved_program_headers: u16,
    /// Page alignment of every appended segment; a power of two.
    pub page_align: u64,
    /// Appended segments lie within these virtual addresses.
    pub addresses: ByteRange,
    /// The shell's own loaded ranges, which no appended segment may overlap.
    pub occupied: Vec<ByteRange>,
    /// The shell image's file length; appended file bytes start at or after it.
    pub file_extent: u64,
}

/// The verified native shell of a target kit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetShellDescriptor {
    pub target: Target,
    /// The digest of the target ABI the shell implements.
    pub abi: Digest,
    /// The digest of the shell image bytes.
    pub image: Digest,
    /// The exact runtime surface the shell exports to the application.
    pub exports: BTreeSet<String>,
    /// The exact symbols the shell imports from the application.
    pub imports: BTreeSet<String>,
    pub geometry: ShellGeometry,
    /// File ranges of the shell the layout may patch, pairwise disjoint.
    pub patchable: Vec<ByteRange>,
    /// File offsets where the layout may anchor its unwind lookup.
    pub unwind_anchors: BTreeSet<u64>,
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend(value.to_le_bytes());
}

fn put_len(out: &mut Vec<u8>, len: usize) {
    put_u64(out, u64::try_from(len).expect("a length fits a u64"));
}

fn put_symbols(out: &mut Vec<u8>, symbols: &BTreeSet<String>) {
    put_len(out, symbols.len());
    for symbol in symbols {
        put_len(out, symbol.len());
        out.extend(symbol.as_bytes());
    }
}

fn put_ranges(out: &mut Vec<u8>, ranges: &[ByteRange]) {
    put_len(out, ranges.len());
    for range in ranges {
        put_u64(out, range.start);
        put_u64(out, range.len);
    }
}

impl TargetShellDescriptor {
    /// The digest of the canonical encoding: the kit's
    /// [`KitInput::TargetShell`] input digest.
    pub fn digest(&self) -> Digest {
        let mut out = b"hirsel-target-shell\0".to_vec();
        out.extend(super::OPERATION_ABI_VERSION.to_le_bytes());
        out.push(target_tag(self.target));
        out.extend(self.abi);
        out.extend(self.image);
        put_symbols(&mut out, &self.exports);
        put_symbols(&mut out, &self.imports);
        let geometry = &self.geometry;
        out.extend(geometry.max_load_segments.to_le_bytes());
        out.extend(geometry.reserved_program_headers.to_le_bytes());
        put_u64(&mut out, geometry.page_align);
        put_ranges(&mut out, &[geometry.addresses]);
        put_ranges(&mut out, &geometry.occupied);
        put_u64(&mut out, geometry.file_extent);
        put_ranges(&mut out, &self.patchable);
        put_len(&mut out, self.unwind_anchors.len());
        for anchor in &self.unwind_anchors {
            put_u64(&mut out, *anchor);
        }
        digest(&out)
    }
}

/// Segment protection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Protection {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

/// One appended load segment of a layout plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoadSegment {
    pub address: u64,
    pub file_offset: u64,
    pub file_size: u64,
    /// Loaded size; the tail past `file_size` is zero-filled.
    pub memory_size: u64,
    pub protection: Protection,
}

/// One write into a patchable shell field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Patch {
    pub field: ByteRange,
}

/// The physical plan a Direct layout proposes for a closed executable.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutGeometry {
    pub target: Target,
    /// The target ABI the layout was computed against.
    pub abi: Digest,
    pub segments: Vec<LoadSegment>,
    /// Program headers the plan needs besides its load segments.
    pub other_program_headers: u16,
    pub patches: Vec<Patch>,
    /// The unwind anchor the layout patches, if any.
    pub unwind_anchor: Option<u64>,
    /// Symbols the application imports from the shell.
    pub imports: BTreeSet<String>,
    /// Symbols the application exports to the shell.
    pub exports: BTreeSet<String>,
}

/// Why a shell or a layout plan was refused. Nothing is published.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShellRefusal {
    /// The admitted kit is not the target kit of a standalone Direct layout.
    Role {
        side: Side,
        role: Role,
    },
    /// The target pin lacks executable output.
    ExecutableOutput,
    /// The admitted target kit holds no shell.
    MissingShell,
    /// The descriptor is not the shell the target kit pins.
    Tampered,
    Target {
        shell: Target,
        required: Target,
    },
    Abi,
    PageAlign(u64),
    /// The descriptor's own patchable fields overlap or overflow.
    PatchableFields,
    LoadSegments {
        count: usize,
        max: u16,
    },
    ProgramHeaders {
        needed: usize,
        reserved: u16,
    },
    WritableExecutable {
        segment: usize,
    },
    /// Empty, or loaded smaller than its file bytes.
    SegmentSize {
        segment: usize,
    },
    Misaligned {
        segment: usize,
    },
    OutOfRange {
        segment: usize,
    },
    Overlap {
        segment: usize,
    },
    /// The segment's file bytes overlap the shell image or an earlier
    /// appended segment's file bytes.
    FileRange {
        segment: usize,
    },
    PatchOutsideField {
        patch: usize,
    },
    PatchOverlap {
        patch: usize,
    },
    UnwindAnchor(u64),
    UnauthorizedImport(String),
    UnauthorizedExport(String),
    UnresolvedImport(String),
}

/// A layout plan admitted against its kit's shell. Only
/// [`validate_target_shell`] constructs one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedShell {
    shell: Digest,
    image: Digest,
    target: Target,
    segments: usize,
}

impl VerifiedShell {
    /// The descriptor digest, equal to the kit's shell input.
    pub fn shell(&self) -> Digest {
        self.shell
    }

    pub fn image(&self) -> Digest {
        self.image
    }

    pub fn target(&self) -> Target {
        self.target
    }

    pub fn segments(&self) -> usize {
        self.segments
    }
}

/// Validates `geometry` against `shell`, bound to the admitted target kit of
/// a standalone Direct layout, before publication.
pub fn validate_target_shell(
    shell: &TargetShellDescriptor,
    kit: &AdmittedKit,
    geometry: &LayoutGeometry,
) -> Result<VerifiedShell, ShellRefusal> {
    let standalone = Role::DirectLayout { standalone: true };
    if kit.side != Side::Target || kit.pin.role != standalone {
        return Err(ShellRefusal::Role {
            side: kit.side,
            role: kit.pin.role,
        });
    }
    if !kit.pin.grants.contains(Grant::ExecutableOutput) {
        return Err(ShellRefusal::ExecutableOutput);
    }
    let bound = kit
        .inputs
        .get(&KitInput::TargetShell)
        .ok_or(ShellRefusal::MissingShell)?;
    if *bound != shell.digest() {
        return Err(ShellRefusal::Tampered);
    }
    for (shell_target, required) in [
        (shell.target, kit.pin.target),
        (shell.target, geometry.target),
    ] {
        if shell_target != required {
            return Err(ShellRefusal::Target {
                shell: shell_target,
                required,
            });
        }
    }
    if geometry.abi != shell.abi {
        return Err(ShellRefusal::Abi);
    }
    check_segments(&shell.geometry, geometry)?;
    check_patches(shell, geometry)?;
    check_symbols(shell, geometry)?;
    Ok(VerifiedShell {
        shell: *bound,
        image: shell.image,
        target: shell.target,
        segments: geometry.segments.len(),
    })
}

fn check_segments(shell: &ShellGeometry, geometry: &LayoutGeometry) -> Result<(), ShellRefusal> {
    if !shell.page_align.is_power_of_two() {
        return Err(ShellRefusal::PageAlign(shell.page_align));
    }
    let count = geometry.segments.len();
    if count > usize::from(shell.max_load_segments) {
        return Err(ShellRefusal::LoadSegments {
            count,
            max: shell.max_load_segments,
        });
    }
    let needed = count + usize::from(geometry.other_program_headers);
    if needed > usize::from(shell.reserved_program_headers) {
        return Err(ShellRefusal::ProgramHeaders {
            needed,
            reserved: shell.reserved_program_headers,
        });
    }
    let mut placed: Vec<ByteRange> = Vec::with_capacity(count);
    let mut written: Vec<ByteRange> = Vec::with_capacity(count);
    for (index, segment) in geometry.segments.iter().enumerate() {
        let protection = segment.protection;
        if protection.write && protection.execute {
            return Err(ShellRefusal::WritableExecutable { segment: index });
        }
        if segment.memory_size == 0 || segment.memory_size < segment.file_size {
            return Err(ShellRefusal::SegmentSize { segment: index });
        }
        if segment.address % shell.page_align != 0 || segment.file_offset % shell.page_align != 0 {
            return Err(ShellRefusal::Misaligned { segment: index });
        }
        let range = ByteRange {
            start: segment.address,
            len: segment.memory_size,
        };
        if segment.file_offset.checked_add(segment.file_size).is_none()
            || !shell.addresses.contains(range)
        {
            return Err(ShellRefusal::OutOfRange { segment: index });
        }
        if shell
            .occupied
            .iter()
            .chain(&placed)
            .any(|other| range.overlaps(*other))
        {
            return Err(ShellRefusal::Overlap { segment: index });
        }
        let file = ByteRange {
            start: segment.file_offset,
            len: segment.file_size,
        };
        if file.start < shell.file_extent
            || (file.len != 0 && written.iter().any(|other| other.overlaps(file)))
        {
            return Err(ShellRefusal::FileRange { segment: index });
        }
        placed.push(range);
        if file.len != 0 {
            written.push(file);
        }
    }
    Ok(())
}

fn check_patches(
    shell: &TargetShellDescriptor,
    geometry: &LayoutGeometry,
) -> Result<(), ShellRefusal> {
    for (at, field) in shell.patchable.iter().enumerate() {
        if field.end().is_none()
            || shell.patchable[..at]
                .iter()
                .any(|earlier| earlier.overlaps(*field))
        {
            return Err(ShellRefusal::PatchableFields);
        }
    }
    for (index, patch) in geometry.patches.iter().enumerate() {
        if patch.field.len == 0
            || !shell
                .patchable
                .iter()
                .any(|field| field.contains(patch.field))
        {
            return Err(ShellRefusal::PatchOutsideField { patch: index });
        }
        if geometry.patches[..index]
            .iter()
            .any(|earlier| earlier.field.overlaps(patch.field))
        {
            return Err(ShellRefusal::PatchOverlap { patch: index });
        }
    }
    match geometry.unwind_anchor {
        Some(anchor) if !shell.unwind_anchors.contains(&anchor) => {
            Err(ShellRefusal::UnwindAnchor(anchor))
        }
        _ => Ok(()),
    }
}

fn check_symbols(
    shell: &TargetShellDescriptor,
    geometry: &LayoutGeometry,
) -> Result<(), ShellRefusal> {
    if let Some(symbol) = geometry.imports.difference(&shell.exports).next() {
        return Err(ShellRefusal::UnauthorizedImport(symbol.clone()));
    }
    if let Some(symbol) = geometry.exports.difference(&shell.imports).next() {
        return Err(ShellRefusal::UnauthorizedExport(symbol.clone()));
    }
    if let Some(symbol) = shell.imports.difference(&geometry.exports).next() {
        return Err(ShellRefusal::UnresolvedImport(symbol.clone()));
    }
    Ok(())
}
