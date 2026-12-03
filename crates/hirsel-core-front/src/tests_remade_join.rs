use crate::tests::program_inputs;
use crate::{Emitter, Program};
use hirsel_core_ir::wf;

/// Bug (Cenote 12041, lane 6488): `list.push` / `map.insert` prepare a joined destination
/// (`local slot | heap element`), and an `if`/`else` expression writing into that destination
/// forwards `pointer(join_addr)` into a second join. When `share_slots` shares `local slot`
/// with an earlier dropped temporary on an unrelated branch, `wf::own` must read the first
/// join's state rather than the shared slot's stale drop across `specialize_view_unit`,
/// `share_slots`, `wf::specialized_unit`, and `residue::specialize_unit`.
#[test]
fn remade_join_pointer_after_shared_slot_drop_passes_wf_and_residue() {
    let source = r#"
resource type Mark {
    id: u64
} drop(m) {
    let _ = m.id
}

type Posted {
    rev: String,
    body: String,
    mark: Mark
}

fn lookup(take target: String) -> Result[u64, String] {
    if target == "err" {
        return Error(string.from("bad"))
    }
    Ok(string.byte_len(target))
}

fn make_posted(conv_id: u64, take body: String, id: u64) -> Result[Posted, String] {
    if conv_id == 0 {
        return Error(string.from("zero"))
    }
    Ok(Posted(rev: string.from("r1"), body: take body, mark: result.unwrap(Mark(id: id))))
}

fn ice_repro(flag_a: bool, flag_b: bool, take target: String, take body: String) -> Result[u64, String] {
    let mut conv_id: u64 = 0
    if flag_a {
        conv_id = 1
    } else {
        if target == "" {
            return Error(string.from("empty"))
        }
        if flag_b {
            conv_id = lookup(take target)?
        } else {
            conv_id = 2
        }
    }
    let mut blocks: List[String] = list.new()
    list.push(mut blocks, if body != "" { take body } else { string.from(" ") })
    let posted = make_posted(conv_id, string.from("ok"), conv_id + 100u64)?
    let mut out = string.new()
    string.push(mut out, posted.rev)
    string.push(mut out, posted.body)
    Ok(conv_id * 100u64 + string.byte_len(out) * 10u64 + string.byte_len(blocks[0]))
}

fn map_repro(flag_a: bool, flag_b: bool, take target: String, take body: String) -> Result[u64, String] {
    if !flag_a {
        if target == "" || target == "x" {
            return Error(string.from("empty"))
        }
    }
    let mut m: Map[u64, String] = map.new()
    let _ = map.insert(mut m, 1u64, if flag_b { take body } else { string.from("fallback") })
    Ok(map.len(m))
}
"#;
    let (index, modules) = program_inputs(source);
    let program = Program::declare(&index, &modules);
    assert!(
        program.refusals.is_empty() && program.gaps.is_empty(),
        "{:?} {:?}",
        program.refusals,
        program.gaps
    );
    let mut emitter = Emitter::new();
    for (f, fd) in program.fns.iter().enumerate() {
        if !fd.path.package_is("app", "1") {
            continue;
        }
        let check = program.check_lower(f, &mut emitter);
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{}: {check:?}",
            fd.path
        );
    }
    emitter.seal();
    wf::module(&emitter.module).unwrap();

    let mut shared = emitter.module.clone();
    let recipes = hirsel_core_layout::compute(&shared.types).unwrap();
    let imported = hirsel_core_ir::extent::ViewImports::new();
    hirsel_core_ir::extent::specialize_view_unit(&mut shared, &recipes, &imported, None);
    wf::specialized_unit(&shared, &imported).unwrap();
    {
        let hirsel_core_ir::Module {
            functions,
            signatures,
            ..
        } = &mut shared;
        for body in functions.iter_mut().filter_map(|f| f.body.as_mut()) {
            hirsel_core_ir::extent::share_slots(body, signatures);
        }
    }
    wf::specialized_unit(&shared, &imported).unwrap();
    hirsel_core_ir::residue::specialize_unit(&mut shared, &imported);
}
