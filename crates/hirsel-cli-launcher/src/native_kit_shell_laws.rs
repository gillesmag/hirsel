//! Target shell laws: a layout plan is validated against the shell the
//! target kit actually pins, with the target kit admitted through
//! `admit_edge` (the production admission entry), before any publication.

use crate::native_kit_laws::{EXECUTION, HOST, OUTPUT, edge, kit};
use hirsel_core_layout::Target;
use hirsel_rt_host::native_kit::shell::{
    ByteRange, LayoutGeometry, LoadSegment, Patch, Protection, ShellGeometry, ShellRefusal,
    TargetShellDescriptor, validate_target_shell,
};
use hirsel_rt_host::native_kit::{AdmittedKit, KitInput, Role, Side, admit_edge};

const PAGE: u64 = 0x1000;
const BASE: u64 = 0x40_0000;
/// Exclusive end of the permitted address window.
const LIMIT: u64 = 0x50_0000;

fn range(start: u64, len: u64) -> ByteRange {
    ByteRange { start, len }
}

fn symbols(names: &[&str]) -> std::collections::BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn shell() -> TargetShellDescriptor {
    TargetShellDescriptor {
        target: OUTPUT,
        abi: [0xab; 32],
        image: [0x5e; 32],
        exports: symbols(&["rt_alloc", "rt_fail", "rt_write"]),
        imports: symbols(&["app_main"]),
        geometry: ShellGeometry {
            max_load_segments: 2,
            reserved_program_headers: 3,
            page_align: PAGE,
            addresses: range(BASE, LIMIT - BASE),
            // The shell's own startup and runtime pages at the window base.
            occupied: vec![range(BASE, 4 * PAGE)],
            file_extent: 4 * PAGE,
        },
        patchable: vec![range(0x100, 16), range(0x200, 8)],
        unwind_anchors: [0x200].into(),
    }
}

const RX: Protection = Protection {
    read: true,
    write: false,
    execute: true,
};
const RW: Protection = Protection {
    read: true,
    write: true,
    execute: false,
};

fn segment(address: u64, size: u64, protection: Protection) -> LoadSegment {
    LoadSegment {
        address,
        file_offset: address - BASE,
        file_size: size,
        memory_size: size,
        protection,
    }
}

/// A plan at the shell's maximum geometry: both load segments, every
/// reserved program header, and a data segment ending exactly at the limit.
fn plan() -> LayoutGeometry {
    LayoutGeometry {
        target: OUTPUT,
        abi: [0xab; 32],
        segments: vec![
            segment(BASE + 4 * PAGE, 2 * PAGE, RX),
            segment(LIMIT - PAGE, PAGE, RW),
        ],
        other_program_headers: 1,
        patches: vec![Patch {
            field: range(0x100, 8),
        }],
        unwind_anchor: Some(0x200),
        imports: symbols(&["rt_alloc", "rt_write"]),
        exports: symbols(&["app_main"]),
    }
}

/// Admits a standalone Direct layout edge whose target kit pins `shell`, and
/// returns the admitted target kit.
fn bound(shell: &TargetShellDescriptor) -> AdmittedKit {
    let role = Role::DirectLayout { standalone: true };
    let producer = kit(1, HOST, &EXECUTION);
    let mut target = kit(2, OUTPUT, &[KitInput::Provider]);
    target.inputs.insert(KitInput::TargetShell, shell.digest());
    let edge = edge(role, &producer, &target);
    admit_edge(role, HOST, OUTPUT, &edge, &producer, Some(&target))
        .unwrap()
        .target
        .unwrap()
}

fn refusal(
    shell: &TargetShellDescriptor,
    kit: &AdmittedKit,
    plan: &LayoutGeometry,
) -> ShellRefusal {
    validate_target_shell(shell, kit, plan).expect_err("the plan should be refused")
}

#[test]
fn native_kit_shell_admits_a_closed_plan_at_maximum_geometry() {
    let shell = shell();
    let kit = bound(&shell);
    let verified = validate_target_shell(&shell, &kit, &plan()).unwrap();
    assert_eq!(verified.shell(), kit.inputs[&KitInput::TargetShell]);
    assert_eq!(verified.image(), [0x5e; 32]);
    assert_eq!(verified.target(), OUTPUT);
    assert_eq!(verified.segments(), 2);
    // Zero-fill past the file bytes is admitted.
    let mut tight = plan();
    tight.segments[1].file_size = 0x10;
    validate_target_shell(&shell, &kit, &tight).unwrap();
}

#[test]
fn native_kit_shell_binding_refusals() {
    let shell = shell();
    let kit = bound(&shell);
    // Any change to the descriptor after the kit bound it, including a
    // widened export surface, no longer matches the pinned shell input.
    let tampers: [fn(&mut TargetShellDescriptor); 3] = [
        |shell| shell.image[0] ^= 1,
        |shell| {
            shell.exports.insert("compile_module".to_owned());
        },
        |shell| shell.geometry.max_load_segments += 1,
    ];
    for tamper in tampers {
        let mut tampered = shell.clone();
        tamper(&mut tampered);
        assert_eq!(refusal(&tampered, &kit, &plan()), ShellRefusal::Tampered);
    }
    let mut missing = kit.clone();
    missing.inputs.remove(&KitInput::TargetShell);
    assert_eq!(
        refusal(&shell, &missing, &plan()),
        ShellRefusal::MissingShell
    );
    let mut unexecutable = kit.clone();
    unexecutable.pin.grants = hirsel_rt_host::native_kit::GrantSet::of(&[
        hirsel_rt_host::native_kit::Grant::ProviderBindings,
    ]);
    assert_eq!(
        refusal(&shell, &unexecutable, &plan()),
        ShellRefusal::ExecutableOutput
    );
    // A packed layout's target kit or the producer kit is not a shell holder.
    let mut packed = kit.clone();
    packed.pin.role = Role::DirectLayout { standalone: false };
    assert_eq!(
        refusal(&shell, &packed, &plan()),
        ShellRefusal::Role {
            side: Side::Target,
            role: Role::DirectLayout { standalone: false }
        }
    );
    let mut producer = kit.clone();
    producer.side = Side::Producer;
    assert!(matches!(
        refusal(&shell, &producer, &plan()),
        ShellRefusal::Role {
            side: Side::Producer,
            ..
        }
    ));
    let mut foreign = plan();
    foreign.target = Target::X86_64Linux;
    assert_eq!(
        refusal(&shell, &kit, &foreign),
        ShellRefusal::Target {
            shell: OUTPUT,
            required: Target::X86_64Linux
        }
    );
    let mut other_abi = plan();
    other_abi.abi[31] ^= 1;
    assert_eq!(refusal(&shell, &kit, &other_abi), ShellRefusal::Abi);
}

#[test]
fn native_kit_shell_segment_geometry_refusals() {
    let shell = shell();
    let kit = bound(&shell);
    type Case = (&'static str, fn(&mut LayoutGeometry), ShellRefusal);
    let cases: [Case; 13] = [
        (
            "writable executable",
            |p| p.segments[1].protection.execute = true,
            ShellRefusal::WritableExecutable { segment: 1 },
        ),
        (
            "one load segment past the maximum",
            |p| p.segments.push(segment(BASE + 8 * PAGE, PAGE, RW)),
            ShellRefusal::LoadSegments { count: 3, max: 2 },
        ),
        (
            "one program header past the reservation",
            |p| p.other_program_headers = 2,
            ShellRefusal::ProgramHeaders {
                needed: 4,
                reserved: 3,
            },
        ),
        (
            "one byte past the address limit",
            |p| p.segments[1].memory_size = PAGE + 1,
            ShellRefusal::OutOfRange { segment: 1 },
        ),
        (
            "below the address window",
            |p| p.segments[0].address = BASE - 2 * PAGE,
            ShellRefusal::OutOfRange { segment: 0 },
        ),
        (
            "end overflows the address space",
            |p| p.segments[0].address = u64::MAX - (PAGE - 1),
            ShellRefusal::OutOfRange { segment: 0 },
        ),
        (
            "file range overflows",
            |p| p.segments[0].file_offset = u64::MAX - (PAGE - 1),
            ShellRefusal::OutOfRange { segment: 0 },
        ),
        (
            "misaligned address",
            |p| p.segments[0].address += 0x10,
            ShellRefusal::Misaligned { segment: 0 },
        ),
        (
            "overlaps the shell's own pages",
            |p| p.segments[0].address = BASE + 3 * PAGE,
            ShellRefusal::Overlap { segment: 0 },
        ),
        (
            "overlaps an earlier appended segment",
            |p| p.segments[1] = segment(BASE + 5 * PAGE, PAGE, RW),
            ShellRefusal::Overlap { segment: 1 },
        ),
        (
            "loaded smaller than its file bytes",
            |p| p.segments[1].memory_size = 0x10,
            ShellRefusal::SegmentSize { segment: 1 },
        ),
        (
            "file bytes over the shell image",
            |p| p.segments[0].file_offset = 0,
            ShellRefusal::FileRange { segment: 0 },
        ),
        (
            "file bytes over an earlier segment's",
            |p| p.segments[1].file_offset = 5 * PAGE,
            ShellRefusal::FileRange { segment: 1 },
        ),
    ];
    for (name, mutate, expected) in cases {
        let mut plan = plan();
        mutate(&mut plan);
        assert_eq!(refusal(&shell, &kit, &plan), expected, "{name}");
    }
    // A shell admitting fewer segments than the old plan needs refuses it:
    // the capacity check reads the bound shell, not a fixed reservation.
    let mut narrow = shell.clone();
    narrow.geometry.max_load_segments = 1;
    assert_eq!(
        refusal(&narrow, &bound(&narrow), &plan()),
        ShellRefusal::LoadSegments { count: 2, max: 1 }
    );
}

#[test]
fn native_kit_shell_patch_and_symbol_refusals() {
    let shell = shell();
    let kit = bound(&shell);
    type Case = (&'static str, fn(&mut LayoutGeometry), ShellRefusal);
    let cases: [Case; 7] = [
        (
            "overlapping patches",
            |p| {
                p.patches.push(Patch {
                    field: range(0x104, 4),
                })
            },
            ShellRefusal::PatchOverlap { patch: 1 },
        ),
        (
            "patch straddling a field end",
            |p| p.patches[0].field = range(0x10c, 8),
            ShellRefusal::PatchOutsideField { patch: 0 },
        ),
        (
            "patch overflowing the address space",
            |p| p.patches[0].field = range(u64::MAX, 2),
            ShellRefusal::PatchOutsideField { patch: 0 },
        ),
        (
            "unwind anchor outside the shell's anchors",
            |p| p.unwind_anchor = Some(0x100),
            ShellRefusal::UnwindAnchor(0x100),
        ),
        (
            "compiler symbol import",
            |p| {
                p.imports.insert("compile_module".to_owned());
            },
            ShellRefusal::UnauthorizedImport("compile_module".to_owned()),
        ),
        (
            "linker symbol export",
            |p| {
                p.exports.insert("link_objects".to_owned());
            },
            ShellRefusal::UnauthorizedExport("link_objects".to_owned()),
        ),
        (
            "unsatisfied shell import",
            |p| p.exports.clear(),
            ShellRefusal::UnresolvedImport("app_main".to_owned()),
        ),
    ];
    for (name, mutate, expected) in cases {
        let mut plan = plan();
        mutate(&mut plan);
        assert_eq!(refusal(&shell, &kit, &plan), expected, "{name}");
    }
    // A shell whose own patchable fields overlap is refused even when bound.
    let mut overlapping = shell.clone();
    overlapping.patchable.push(range(0x108, 16));
    assert_eq!(
        refusal(&overlapping, &bound(&overlapping), &plan()),
        ShellRefusal::PatchableFields
    );
}
