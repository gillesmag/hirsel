use super::{Collection, Incremental, Slot};
use hirsel_core_ids::ContentHash;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

fn bin() -> PathBuf {
    PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin")
}

fn assemble(dir: &Path, name: &str, source: &str) -> Vec<u8> {
    let (input, output) = (dir.join(format!("{name}.s")), dir.join(format!("{name}.o")));
    std::fs::write(&input, source).unwrap();
    let status = Command::new(bin().join("clang"))
        .args(["--target=x86_64-unknown-linux-gnu", "-c"])
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(output).unwrap()
}

/// The oracle: lld's own link of the objects.
fn lld(dir: &Path, objects: &[&[u8]]) -> Vec<u8> {
    let paths: Vec<_> = objects
        .iter()
        .enumerate()
        .map(|(n, bytes)| {
            let path = dir.join(format!("in{n}.o"));
            std::fs::write(&path, bytes).unwrap();
            path
        })
        .collect();
    let image = dir.join("image");
    let status = Command::new(bin().join("ld.lld"))
        .args(["-pie", "--no-dynamic-linker", "-e", "start", "-o"])
        .arg(&image)
        .args(paths)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(image).unwrap()
}

const MAIN: &str = r#"
.text
.globl start
start:
    movq shared@GOTPCREL(%rip), %rax
    call value
    movl $60, %edi
    syscall
.data
.globl shared
shared:
    .quad 7
"#;

/// A unit as the compiler emits one: code that references another object
/// through a relaxable GOT load, read-only data named by a local symbol, a
/// hidden debug symbol named by the unit's key, and a note outside memory.
fn unit(constant: &str, data: u8, debug: char, note: u8) -> String {
    let key = debug.to_string().repeat(64);
    format!(
        r#"
.text
.globl value
.globl __hirsel_debug_{key}_0
.hidden __hirsel_debug_{key}_0
value:
__hirsel_debug_{key}_0:
    movq shared@GOTPCREL(%rip), %rax
    {constant}
    leaq __hirsel_data_7(%rip), %rcx
    ret
.section .rodata.subsection,"a",@progbits
__hirsel_data_7:
    .byte {data}, 1, 2, 3
.section .note.hirsel.source,"",@note
    .long 4, 4, 2
    .asciz "HSL"
    .long {note}
"#
    )
}

/// Law: a resident compiler's patched executable is lld's link of the same
/// objects byte for byte, and an edit the patch cannot place is linked by
/// lld again, after which edits patch over that link.
#[test]
fn a_patched_link_is_the_lld_link_of_the_edited_objects() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let frame = ContentHash::of_bytes(b"frame");
    let main = assemble(dir, "main", MAIN);
    let mut linker = Incremental::default();
    let mut step = |name: &str, unit_source: String, patches: bool| {
        let unit = assemble(dir, name, &unit_source);
        let member: Arc<[u8]> = unit.as_slice().into();
        let objects = [
            Slot::Bytes(&main),
            Slot::Keyed((ContentHash::of_bytes(&unit), 0), &member),
        ];
        let want = lld(dir, &[&main, &unit]);
        match linker.patch(frame, &objects, &|_| Some(())) {
            Ok(image) => {
                assert!(patches, "{name}: patched an edit lld must link");
                assert!(*image == want, "{name}: the patched image is not lld's");
            }
            Err(_) => {
                assert!(
                    !patches,
                    "{name}: an edit the patch places fell back to lld"
                );
                linker
                    .remember(frame, &objects, &Arc::new(want), Collection::default())
                    .unwrap();
            }
        }
    };
    step("cold", unit("movl $1, %eax", 5, 'a', 9), false);
    // The constant, the data byte, the debug symbol's name and the note.
    step("constant", unit("movl $2, %eax", 6, 'b', 10), true);
    step("constant-again", unit("movl $3, %eax", 6, 'c', 10), true);
    // A longer instruction moves everything after it.
    step("longer", unit("movabsq $3, %rax", 6, 'c', 10), false);
    step("after-fallback", unit("movabsq $4, %rax", 7, 'd', 11), true);
}

/// Plan both member edits, refuse a later member that grew, then link the
/// earlier edit against the same remembered image before rearming with LLD.
#[test]
fn seeded_member_edits_match_lld_across_decline_retry_and_recovery() {
    use super::Decline;

    fn slots<'a>(start: &'a [u8], members: &'a [Arc<[u8]>; 2]) -> [Slot<'a>; 3] {
        let keyed = |n: usize| {
            let bytes = &members[n];
            Slot::Keyed((ContentHash::of_bytes(bytes), 0), bytes)
        };
        [Slot::Bytes(start), keyed(0), keyed(1)]
    }

    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let start = assemble(
        dir,
        "start",
        &MAIN.replace("    call value", "    call value\n    call other"),
    );
    let frame = ContentHash::of_bytes(b"frame");
    for seed in [11u8, 28, 47, 82] {
        let make = |name: &str, values: [u8; 2], right_grows: bool| {
            [0, 1].map(|n| {
                let value = values[n];
                let instruction = if n == 1 && right_grows {
                    format!("movabsq ${value}, %rax")
                } else {
                    format!("movl ${value}, %eax")
                };
                let data = if (seed as usize + n) % 2 == 0 {
                    value
                } else {
                    seed
                };
                let note = if (seed as usize + n) % 2 == 0 {
                    seed
                } else {
                    value
                };
                let mut source = unit(&instruction, data, ['a', 'b'][n], note);
                if n == 1 {
                    source = source
                        .replace("value", "other")
                        .replace("__hirsel_data_7", "__hirsel_data_8")
                        .replace(".note.hirsel.source", ".note.hirsel.other");
                }
                Arc::from(assemble(dir, &format!("{name}{n}"), &source))
            })
        };
        let draw = |stage: u8| {
            let bytes = ContentHash::of_bytes(&[seed, stage]).0;
            [stage * 32 + bytes[0] % 32, stage * 32 + bytes[1] % 32]
        };
        let clean =
            |members: &[Arc<[u8]>; 2]| Arc::new(lld(dir, &[&start, &members[0], &members[1]]));
        let base = make("base", draw(0), false);
        let mut linker = Incremental::default();
        linker
            .remember(
                frame,
                &slots(&start, &base),
                &clean(&base),
                Collection::default(),
            )
            .unwrap();

        let mut patches = 0;
        let mut patch = |linker: &mut Incremental, step: &str, members: &[Arc<[u8]>; 2]| {
            let image = linker
                .patch(frame, &slots(&start, members), &|_| Some(()))
                .unwrap_or_else(|reason| panic!("seed {seed}, {step}: {reason:?}"));
            assert!(
                image == clean(members),
                "seed {seed}, {step}: patched bytes differ from LLD"
            );
            patches += 1;
            image
        };
        let both = make("both", draw(1), false);
        let predecessor = patch(&mut linker, "both members", &both);
        let resized = make("resized", draw(2), true);
        let mut declines = 0;
        let mut decline = |linker: &mut Incremental, step: &str, predecessor: &[u8]| {
            assert_eq!(
                linker
                    .patch(frame, &slots(&start, &resized), &|_| Some(()))
                    .err(),
                Some(Decline::UnplaceableEdit),
                "seed {seed}, {step}"
            );
            assert!(
                linker.0.as_ref().unwrap().image.as_slice() == predecessor,
                "seed {seed}, {step}: decline changed the remembered image"
            );
            declines += 1;
        };
        decline(&mut linker, "late resize", &predecessor);
        // Reuse the earlier edit from the declined pair and the unchanged
        // right member. This also proves the first member was placeable.
        let retry = [Arc::clone(&resized[0]), Arc::clone(&both[1])];
        let retried = patch(&mut linker, "retry before LLD", &retry);
        decline(&mut linker, "resize after retry", &retried);
        linker
            .remember(
                frame,
                &slots(&start, &resized),
                &clean(&resized),
                Collection::default(),
            )
            .unwrap();
        let recovered = make("recovered", draw(3), true);
        patch(&mut linker, "both after LLD", &recovered);
        assert_eq!((patches, declines), (3, 2), "seed {seed}");
    }
}

/// A Cranelift unit with one static, `d0`, holding `byte`, which its
/// function names; the function returns `value`.
fn cranelift_unit(name: &str, byte: u8, value: u8) -> Vec<u8> {
    let text = format!(
        "core v1\nstatic d0 = align 1 hex {byte:02x}\nsig g0 = () -> (u64)\ninst n0 = app@1/main/{name} [] []\nfn f0 = n0 g0 {{\nb0():\n  v0: ptr(static d0) = static d0\n  v1: u64 = const {value}\n  return v1\n}}\n"
    );
    let module = hirsel_core_ir::text::parse(&text).unwrap();
    let options = hirsel_cranelift::core::Options {
        target: hirsel_core_layout::Target::X86_64Linux.triple(),
        codegen: hirsel_core_ids::CodegenProfile::Dev,
        debug_lines: false,
    };
    // As the driver keys a unit's object, by its content.
    hirsel_cranelift::core::emit_object(&module, &options, ContentHash::of_bytes(text.as_bytes()))
        .unwrap()
        .bytes
}

/// Law: two members whose statics share an index each place their own, so
/// an edit to one member's static patches the image to lld's link of the
/// edited objects instead of falling back to lld.
#[test]
fn an_edited_static_patches_beside_another_members_static_of_its_index() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let frame = ContentHash::of_bytes(b"frame");
    let start = assemble(dir, "start", ".text\n.globl start\nstart:\n    ret\n");
    let left = cranelift_unit("left", 5, 1);
    let mut linker = Incremental::default();
    let mut link = |right: &[u8]| {
        let members: [Arc<[u8]>; 2] = [left.as_slice().into(), right.into()];
        let objects = [
            Slot::Bytes(&start),
            Slot::Keyed((ContentHash::of_bytes(&left), 0), &members[0]),
            Slot::Keyed((ContentHash::of_bytes(right), 0), &members[1]),
        ];
        let want = Arc::new(lld(dir, &[&start, &left, right]));
        let patched = linker.patch(frame, &objects, &|_| Some(())).ok();
        if patched.is_none() {
            linker
                .remember(frame, &objects, &want, Collection::default())
                .unwrap();
        }
        (patched, want)
    };
    assert!(link(&cranelift_unit("right", 5, 1)).0.is_none());
    let (patched, want) = link(&cranelift_unit("right", 6, 1));
    let patched = patched.expect("the edited static fell back to lld");
    assert!(patched == want, "the patched image is not lld's");
}

/// Law: the compiler defines each function weak under a name its body does
/// not change, so a function-body edit patches the image to lld's link of
/// the edited objects when lld keeps that slot's copy: two members, each the
/// only definition of its function.
#[test]
fn a_function_body_edit_patches_the_weak_definition_lld_kept() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let frame = ContentHash::of_bytes(b"frame");
    let start = assemble(dir, "start", ".text\n.globl start\nstart:\n    ret\n");
    let left = cranelift_unit("left", 5, 1);
    let mut linker = Incremental::default();
    let mut patched = 0;
    for value in [1, 2, 3] {
        let right = cranelift_unit("right", 5, value);
        let members: [Arc<[u8]>; 2] = [left.as_slice().into(), right.as_slice().into()];
        let objects = [
            Slot::Bytes(&start),
            Slot::Keyed((ContentHash::of_bytes(&left), 0), &members[0]),
            Slot::Keyed((ContentHash::of_bytes(&right), 0), &members[1]),
        ];
        let want = Arc::new(lld(dir, &[&start, &left, &right]));
        match linker.patch(frame, &objects, &|_| Some(())) {
            Ok(image) => {
                assert!(
                    *image == *want,
                    "const {value}: the patched image is not lld's"
                );
                patched += 1;
            }
            Err(_) => linker
                .remember(frame, &objects, &want, Collection::default())
                .unwrap(),
        }
    }
    assert_eq!(patched, 2, "a function-body edit fell back to lld");
}

/// `value` defined `bind` (`weak` or `globl`), returning `n`.
fn defines_value(bind: &str, n: u8) -> String {
    format!(".text\n.{bind} value\nvalue:\n    movl ${n}, %eax\n    ret\n")
}

/// Law: lld keeps the first weak definition of a name, and a strong one over
/// any weak one, from a slot or from an input outside the slots. An edit to
/// a weak copy lld did not keep falls back to lld; patching it would write
/// over the copy lld kept, whose bytes are the same.
#[test]
fn an_edited_weak_copy_lld_did_not_keep_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let frame = ContentHash::of_bytes(b"frame");
    let main = assemble(
        dir,
        "main",
        ".text\n.globl start\nstart:\n    call value\n    ret\n",
    );
    // Each case: the two members before and after the edit, and an object
    // outside the slots.
    let cases = [
        ("second-weak", ["weak", "weak"], 1, None),
        ("second-strong", ["weak", "globl"], 0, None),
        ("outside-strong", ["weak", "weak"], 0, Some("globl")),
    ];
    for (name, [first, second], edited, outside) in cases {
        let outside = outside.map(|bind| {
            let bytes = assemble(dir, &format!("{name}-outside"), &defines_value(bind, 1));
            let path = dir.join(format!("{name}-outside.o"));
            std::fs::write(&path, &bytes).unwrap();
            (bytes, path)
        });
        let paths: Vec<_> = outside.iter().map(|(_, path)| path.clone()).collect();
        let mut linker = Incremental::default();
        for n in [1, 2] {
            let mut units = [first, second].map(|bind| defines_value(bind, 1));
            units[edited] = defines_value([first, second][edited], n);
            let units = [0, 1].map(|i| assemble(dir, &format!("{name}-{n}-{i}"), &units[i]));
            let members: [Arc<[u8]>; 2] = [units[0].as_slice().into(), units[1].as_slice().into()];
            let objects = [
                Slot::Bytes(&main),
                Slot::Keyed((ContentHash::of_bytes(&units[0]), 0), &members[0]),
                Slot::Keyed((ContentHash::of_bytes(&units[1]), 0), &members[1]),
            ];
            let mut inputs = vec![main.as_slice(), &units[0], &units[1]];
            inputs.extend(outside.iter().map(|(bytes, _)| bytes.as_slice()));
            let want = Arc::new(lld(dir, &inputs));
            let patched = linker.patch(frame, &objects, &|defined| {
                for path in &paths {
                    let bytes = std::fs::read(path).ok()?;
                    crate::input_definitions(&bytes, &mut |name| {
                        Ok::<_, std::convert::Infallible>(defined(name))
                    })?
                    .ok()?;
                }
                Some(())
            });
            assert!(
                patched.is_err(),
                "{name}: patched a weak copy lld did not keep"
            );
            linker
                .remember(frame, &objects, &want, Collection::default())
                .unwrap();
        }
    }
}

/// lld's link of the objects as a development link makes it: collecting
/// unreferenced sections, keeping `root`, and reporting what it removed.
fn collecting_lld(dir: &Path, objects: &[&[u8]], root: &str) -> (Vec<u8>, Collection) {
    let paths: Vec<_> = objects
        .iter()
        .enumerate()
        .map(|(n, bytes)| {
            let path = dir.join(format!("in{n}.o"));
            std::fs::write(&path, bytes).unwrap();
            path
        })
        .collect();
    let image = dir.join("image");
    let output = Command::new(bin().join("ld.lld"))
        .args(["-pie", "--no-dynamic-linker", "-e", "start"])
        .args(["--gc-sections", "--print-gc-sections", "-u", root, "-o"])
        .arg(&image)
        .args(&paths)
        .output()
        .unwrap();
    assert!(output.status.success());
    let slot = |file: &[u8]| {
        paths
            .iter()
            .position(|path| path.as_os_str().as_encoded_bytes() == file)
    };
    let roots = ["start", root].map(|name| name.as_bytes().to_vec());
    (
        std::fs::read(image).unwrap(),
        Collection::of(&output.stdout, &slot, roots),
    )
}

/// A unit with one function the entry calls, one nothing refers to, which
/// names a static by a local symbol that carries the unit's key (as the
/// compiler names one), and one that only the hidden global `root` names.
/// The three functions' sections share one name, as the compiler's do.
fn collected_unit(unused: u8, key: char, root: &str) -> String {
    format!(
        r#"
.section .text.subsection,"ax",@progbits,unique,1
.globl value
value:
    movl $1, %eax
    ret
.section .text.subsection,"ax",@progbits,unique,2
unused:
    movl ${unused}, %eax
    leaq hirsel.core.static.{key}(%rip), %rcx
    ret
.section .rodata.subsection,"a",@progbits
hirsel.core.static.{key}:
    .byte {unused}
.section .text.subsection,"ax",@progbits,unique,3
.globl {root}
.hidden {root}
{root}:
    ret
"#
    )
}

/// Bug law: a development link collects unreferenced sections, and an edit
/// to a function lld removed (its bytes, and the keyed local name of the
/// static it reads) patches: the image is lld's collecting link of the
/// edited objects, which holds nothing of that function. Red where the
/// patch looks for the removed section in the image and falls back to lld
/// on every edit of a unit that has one (09e1f2c9). A rename that moves a
/// section out of or into what lld keeps is linked by lld: here the link
/// keeps `rooted_a` by name (`--undefined`), so renaming its definition away
/// removes the section and renaming it back restores it.
#[test]
fn an_edit_in_a_section_lld_collected_patches() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let frame = ContentHash::of_bytes(b"frame");
    let main = assemble(
        dir,
        "main",
        ".text\n.globl start\nstart:\n    call value\n    ret\n",
    );
    let mut linker = Incremental::default();
    let mut step = |name: &str, unit_source: String, patches: bool| {
        let unit = assemble(dir, name, &unit_source);
        let member: Arc<[u8]> = unit.as_slice().into();
        let objects = [
            Slot::Bytes(&main),
            Slot::Keyed((ContentHash::of_bytes(&unit), 0), &member),
        ];
        let (want, collection) = collecting_lld(dir, &[&main, &unit], "rooted_a");
        match linker.patch(frame, &objects, &|_| Some(())) {
            Ok(image) => {
                assert!(patches, "{name}: patched an edit lld must link");
                assert!(*image == want, "{name}: the patched image is not lld's");
            }
            Err(_) => {
                assert!(
                    !patches,
                    "{name}: an edit the patch places fell back to lld"
                );
                linker
                    .remember(frame, &objects, &Arc::new(want), collection)
                    .unwrap();
            }
        }
    };
    step("cold", collected_unit(1, 'a', "rooted_a"), false);
    step("removed", collected_unit(2, 'b', "rooted_a"), true);
    // lld removes the rooted function's section once nothing keeps its name.
    step("unrooted", collected_unit(2, 'b', "rooted_b"), false);
    step("removed-again", collected_unit(3, 'c', "rooted_b"), true);
    // And keeps it again under the name the link roots.
    step("rooted", collected_unit(3, 'c', "rooted_a"), false);
}
