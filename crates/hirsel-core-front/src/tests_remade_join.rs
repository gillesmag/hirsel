use crate::tests::program_inputs;
use crate::{Emitter, Program};
use hirsel_core_ir::wf;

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
    lower_and_check(source);
}

fn lower_and_check(source: &str) {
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
    passes_unit_pipeline(emitter.module);
}

#[test]
fn scalar_instance_stores_its_scoped_capture_at_the_field_type() {
    let (index, modules) = program_inputs(
        r#"
fn bump[C: send](mut c: C) -> u64 {
    1u64
}

fn run(f: scoped fn() -> u64) -> u64 {
    f()
}

fn apply[C: send](mut context: C) -> u64 {
    let check = scoped fn() -> u64 {
        bump(mut context)
    }
    run(check)
}

fn caller() -> u64 {
    let mut x: u64 = 3
    apply(mut x)
}
"#,
    );
    let program = Program::declare(&index, &modules);
    let lower = |name: &str| {
        let path = hirsel_core_ids::DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
        let f = program.fns.iter().position(|f| f.path == path).unwrap();
        let mut emitter = Emitter::new();
        let check = program.check_lower(f, &mut emitter);
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{check:?}"
        );
        (emitter.module, check, path)
    };
    let (caller, _, _) = lower("caller");
    let (source, check, apply) = lower("apply");
    let instance = caller
        .functions
        .iter()
        .find(|f| caller.instances[f.instance.index()].definition == apply)
        .unwrap();
    let identity = caller.identity(instance.instance);
    let argument = caller.instances[instance.instance.index()].arguments[0];
    let (unit, _) = crate::materialize(
        &source,
        check.function.unwrap(),
        &check.template.unwrap(),
        &identity,
        &[&caller.closure(argument)],
    )
    .unwrap();
    passes_unit_pipeline(unit);
}

#[test]
fn own_fn_field_call_with_fallible_argument_passes_wf_and_residue() {
    let source = r#"
type Launch {
    allowance: u64,
    go: own[send] fn(take Box[String], take String) -> Result[u64, u64]
}

fn make() -> Launch {
    Launch(
        allowance: 1u64,
        go: fn(take b: Box[String], take s: String) -> Result[u64, u64] {
            Ok(string.byte_len(b) + string.byte_len(s))
        },
    )
}

fn run(take source: String, take arg: String) -> u64 {
    let prepared = make()
    let n = match (prepared.go)(box.new(take source), take arg) {
        Ok(take x) => take x,
        Error(e) => return e,
    }
    let again = match (prepared.go)(box.new(string.from("b")), string.from("s")) {
        Ok(take x) => take x,
        Error(e) => return e,
    }
    n + again + prepared.allowance
}
"#;
    lower_and_check(source);
}

#[test]
fn own_fn_capture_and_local_called_in_a_loop_pass_wf_and_residue() {
    let source = r#"
fn counter(take pred: own fn(u64) -> bool) -> own fn(u64) -> u64 {
    fn(n: u64) -> u64 {
        let mut hits: u64 = 0
        let mut i: u64 = 0
        loop {
            if i == n {
                break hits
            }
            if pred(i) {
                hits += 1
            }
            i += 1
        }
    }
}

fn run(take tag: String) -> u64 {
    let even: own fn(u64) -> bool = fn(x: u64) -> bool {
        x % 2 == 0 && string.byte_len(tag) > 0
    }
    let first = if even(2) { 1u64 } else { 0u64 }
    let second = if even(3) { 1u64 } else { 0u64 }
    let count = counter(take even)
    count(4) + count(6) + first + second
}
"#;
    lower_and_check(source);
}

#[test]
fn view_local_bound_and_reassigned_in_a_loop_lends_its_owner_bytes() {
    let source = r#"
type P {
    s: String
}

fn part() -> u64 {
    let p = P(s: "ab")
    let mut v: View[String] in p = view p.s
    for _ in 0u64 .. 2 {
        v = view p.s
    }
    string.byte_len(v)
}
"#;
    lower_and_check(source);
}

#[test]
fn lent_field_through_a_viewed_temporary_passes_wf_and_residue() {
    let source = r#"
type Chunk: shareable + send {
    n: u64,
    stored: Arc[Bytes]
}

type Staged: shareable + send =
    Raw(Bytes)
    | Sealed(Arc[Chunk])

fn visit(
    staged: Option[Staged],
    f: scoped fn(Option[(View[Bytes], Option[View[Arc[Bytes]]])]) -> u64,
) -> u64 {
    let value: Option[(View[Bytes], Option[View[Arc[Bytes]]])] = match view staged {
        Some(Sealed(chunk)) => Some((view chunk.stored, Some(view chunk.stored))),
        Some(Raw(raw)) => Some((raw, None)),
        None => None,
    }
    f(value)
}
"#;
    lower_and_check(source);
}

fn passes_unit_pipeline(module: hirsel_core_ir::Module) {
    wf::module(&module).unwrap();
    let mut shared = module;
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

#[test]
fn guarded_take_of_local_into_join_then_match_take_then_failure_edge_passes_wf() {
    let source = r#"
type Refusal =
    Held
    | Image(String)

type Event =
    Refused(String, Refusal)
    | Launched(String)

fn push_event(mut out: List[Event], take e: Event) {
    list.push(mut out, take e)
}

fn handle(a: bool, b: bool, n: u64, take child: String) -> List[Event] {
    let mut out: List[Event] = list.new()
    let recipe_refusal: Option[Refusal] = if a { Some(Image(string.from("bad recipe"))) } else { None }
    let refusal = match n {
        0 => Some(Held),
        _ if option.is_some(recipe_refusal) => take recipe_refusal,
        _ => if b { None } else { Some(Held) },
    }
    match take refusal {
        Some(take why) => push_event(mut out, Refused(take child, take why)),
        None => push_event(mut out, Launched(take child)),
    }
    take out
}

fn relay(c: bool, take spare: Refusal, mut out: List[Event]) {
    let held: Option[Refusal] = if c { Some(take spare) } else { None }
    let picked = if c { take held } else { Some(Held) }
    match take picked {
        Some(take why) => push_event(mut out, Refused(string.from("relay"), take why)),
        None => {},
    }
}
"#;
    lower_and_check(source);
}

#[test]
fn slice_in_match_arm_then_take_repro() {
    let source = r#"
type Err =
    Invalid(String)
    | Storage

type Args {
    id: String,
    session_cookie: String,
    name: String,
    slug: Option[String],
}

type CreateArgs {
    id: String,
    slug: String,
    name: String,
    creator_user_id: String,
    creator_label: String,
    jwks_json: String,
}

type Board {
    id: String,
    slug: String,
    name: String,
}

fn trim_view(s: String) -> View[String] in s {
    string.slice(s, 0u64, string.byte_len(s))
}

fn verify(take cookie: String) -> Result[(String, bool), Err] {
    Ok((take cookie, false))
}

fn check_can(user_id: String) -> Result[(), Err] {
    if string.byte_len(user_id) == 0u64 {
        return Error(Storage)
    }
    Ok(())
}

fn clean_line(take raw: String) -> Option[String] {
    Some(take raw)
}

fn resolve_user(user_id: String) -> Result[(String, bool), Err] {
    Ok((string.from(user_id), false))
}

fn valid_hex_id(s: String) -> bool {
    string.byte_len(s) >= 10u64
}

fn valid_slug(s: String) -> bool {
    string.byte_len(s) > 0u64
}

fn slugify(raw: String) -> String {
    string.from(raw)
}

fn fetch(key: String) -> Result[Option[String], String] {
    if string.byte_len(key) == 0u64 {
        return Error(string.from("empty"))
    }
    Ok(Some(string.from("hit")))
}

fn child_issuer() -> Result[String, Err] {
    Ok(string.from("iss"))
}

fn create_board(take args: CreateArgs, take issuer: String) -> Result[Board, Err] {
    let _ = string.byte_len(issuer)
    let CreateArgs(
        id: take id,
        slug: take slug,
        name: take name,
        creator_user_id: _,
        creator_label: _,
        jwks_json: _,
    ) = take args
    Ok(Board(id: take id, slug: take slug, name: take name))
}

fn upsert(id: String, slug: String, name: String) -> Result[(), Err] {
    let _ = string.byte_len(id) + string.byte_len(slug) + string.byte_len(name)
    Ok(())
}

fn session_create_board_entry(take a: Args) -> Result[Board, Err] {
    let Args(
        id: take board_id,
        session_cookie: take cookie,
        name: take raw_name,
        slug: take slug_opt,
    ) = take a
    let (take user_id, _) = verify(take cookie)?
    let _ = check_can(string.from(user_id))?
    let Some(take clean_name) = clean_line(take raw_name) else {
        return Error(Invalid(string.from("invalid board name")))
    }
    if string.byte_len(clean_name) == 0u64 {
        return Error(Invalid(string.from("board name is required")))
    }
    let (take creator_label, _) = resolve_user(string.from(user_id))?
    if !valid_hex_id(board_id) {
        return Error(Invalid(string.from("invalid board ID")))
    }
    let base_slug = match take slug_opt {
        Some(take s) if string.byte_len(trim_view(s)) > 0u64 => {
            let trimmed = string.from(trim_view(s))
            if !valid_slug(trimmed) {
                return Error(Invalid(string.from("invalid board slug")))
            }
            take trimmed
        },
        _ => slugify(string.from(clean_name)),
    }
    let final_slug = match fetch(string.from(base_slug)) ?=> |_| Storage {
        None => take base_slug,
        Some(_) => {
            let mut suff = string.from(base_slug)
            string.push(mut suff, "-")
            string.push(mut suff, string.slice(board_id, 4u64, 10u64))
            take suff
        },
    }
    let jwks_json = match fetch(string.from("jwks")) ?=> |_| Storage {
        Some(take j) => take j,
        None => string.from("{\"keys\":[]}"),
    }
    let child_issuer = child_issuer()?
    let board = create_board(
        CreateArgs(
            id: take board_id,
            slug: take final_slug,
            name: take clean_name,
            creator_user_id: take user_id,
            creator_label: take creator_label,
            jwks_json: take jwks_json,
        ),
        take child_issuer,
    )?
    let _ = upsert(string.from(board.id), string.from(board.slug), string.from(board.name))?
    Ok(take board)
}

fn reversed_arms_and_nested_slice_then_take(
    choice: Option[u64],
    nested: Option[u64],
    take board_id: String,
    take raw: Bytes,
) -> (String, String, Bytes, Bytes) {
    let base = string.from("base")
    let label = match choice {
        Some(_) => {
            let mut s = string.from(base)
            match nested {
                Some(_) => string.push(mut s, string.slice(board_id, 4u64, 10u64)),
                None => string.push(mut s, string.slice(board_id, 0u64, 4u64)),
            }
            take s
        },
        None => take base,
    }
    let copied_bytes = match nested {
        None => clone(raw),
        Some(_) => {
            let mut b: Bytes = list.new()
            list.append(mut b, list.slice(raw, 1u64, 4u64))
            take b
        },
    }
    (take board_id, take label, take raw, take copied_bytes)
}
"#;
    lower_and_check(source);
}
