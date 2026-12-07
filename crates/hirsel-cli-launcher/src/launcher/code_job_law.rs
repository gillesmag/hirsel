/// Law 8b (9431 CP): the job `code_publish` runs names each code object its release was
/// emitted with, once, at its length, and a member names a prior assembly only when that
/// assembly's release was emitted with it. The oracle is the code stores' own directories
/// read with `read_dir`; nothing here decodes a recipe.
#[test]
fn code_job_names_every_object_the_release_was_emitted_with() {
    use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
    use hirsel_core_driver::test_fixtures::{native_options, source_request};
    use hirsel_core_driver::{AssemblyRecord, Backend, Driver, Meter};
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::release_recipe::ObjectRef;
    use std::collections::BTreeSet;
    use std::path::Path;

    // The `Wanted` tag of each code store directory (launcher.hirsel `Wanted`).
    const KINDS: [(&str, u32); 5] = [
        ("groups", 0),
        ("bodies", 1),
        ("annexes", 2),
        ("archives", 3),
        ("values", 4),
    ];
    type Object = (u32, Vec<u8>, u64);
    let emitted = |code: &Path| -> BTreeSet<Object> {
        let mut objects = BTreeSet::new();
        for entry in fs::read_dir(code).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            if name == "recipes" {
                continue;
            }
            let Some(&(_, tag)) = KINDS.iter().find(|(dir, _)| *dir == name) else {
                panic!("the code store holds {name}, which no job kind names");
            };
            for file in fs::read_dir(entry.path()).unwrap() {
                let file = file.unwrap();
                let hex = file.file_name().into_string().unwrap();
                let hash = hirsel_core_ids::hex::decode(&hex).unwrap();
                objects.insert((tag, hash, file.metadata().unwrap().len()));
            }
        }
        objects
    };
    let compiler = hirsel_compiler_id::IDENTITY;
    let release = |source: &str, work: &Path, code: &CodeStore| -> ObjectRef {
        fs::create_dir_all(work).unwrap();
        let options = native_options(compiler, Backend::Cranelift, work);
        let inputs = hirsel_driver_fixtures::native_source_inputs(source, work);
        let checked = Driver::new(compiler)
            .check(source_request(inputs, work), &mut Meter::new(false))
            .unwrap();
        assert!(checked.accepted(), "{:?}", checked.diagnostics);
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let reached = checked.reachable_recipe(&entry, &options).unwrap();
        let hash = checked
            .publish_release(&entry, &reached, &options, code, 1 << 16)
            .unwrap()
            .root();
        let len = fs::metadata(code.path(ObjectKind::Recipe, hash))
            .unwrap()
            .len();
        ObjectRef { hash, len }
    };
    // Both share the recursive group `even`/`odd`; only `current` has a computed constant.
    let group = "fn even(n: u64) -> bool { if n == 0u64 { true } else { odd(n - 1u64) } }\n\
                 fn odd(n: u64) -> bool { if n == 0u64 { false } else { even(n - 1u64) } }\n";
    let prior_source = format!(
        "{group}pub fn main() -> Result[(), Exit] {{ if even(2u64) {{ Ok(()) }} else {{ Error(Exit(status: 2u8)) }} }}\n"
    );
    let current_source = format!(
        "{group}fn seed() -> u64 {{ 3u64 }}\nconst SEED: u64 = seed()\n\
         pub fn main() -> Result[(), Exit] {{ if odd(SEED) {{ Ok(()) }} else {{ Error(Exit(status: 1u8)) }} }}\n"
    );

    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    // The current release alone, for its own objects.
    let alone = CodeStore::new(work.join("alone"));
    release(&current_source, &work.join("a"), &alone);
    let own = emitted(&work.join("alone"));
    // The prior release, then the current one, in the store the job reads.
    let shared = CodeStore::new(work.join("code"));
    let prior_recipe = release(&prior_source, &work.join("p"), &shared);
    let prior_own = emitted(&work.join("code"));
    let recipe = release(&current_source, &work.join("c"), &shared);
    let tags: BTreeSet<u32> = own.iter().map(|(tag, _, _)| *tag).collect();
    // No fixture source reaches a foreign archive; a loose body comes with its annex.
    assert!(
        tags.contains(&0) && tags.contains(&1),
        "the fixture release lacks a kind: {tags:?}"
    );

    fs::create_dir_all(work.join("objects")).unwrap();
    let records = super::objects::Records::open(&work.join("objects")).unwrap();
    let toolchain = ContentHash([9; 32]);
    let decoded_limit =
        hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
    let prior = AssemblyRecord::new_packed(prior_recipe, toolchain, decoded_limit, b"prior");
    records
        .put_assembly(&prior, super::objects::AssembledArtifact::Packed(b"prior"))
        .unwrap();
    let current = AssemblyRecord::new_packed(recipe, toolchain, decoded_limit, b"current");
    let unknown = vec![7u8; 32];
    let job = super::code_job::job(
        &records,
        &shared,
        &current,
        &[prior.identity.0.to_vec(), unknown, vec![1, 2]],
        4242,
    )
    .unwrap();

    // CodeJob, as `platform-fetch.hirsel` decodes it.
    let mut at = 0usize;
    let mut take = |n: usize| {
        let bytes = &job[at..at + n];
        at += n;
        bytes.to_vec()
    };
    let u32_of = |b: Vec<u8>| u32::from_le_bytes(b.try_into().unwrap());
    let u64_of = |b: Vec<u8>| u64::from_le_bytes(b.try_into().unwrap());
    let n = u32_of(take(4)) as usize;
    assert_eq!(take(n), recipe.hash.0, "the job's recipe");
    assert_eq!(u64_of(take(8)), recipe.len, "the job's recipe length");
    let mut members = BTreeSet::new();
    let mut covered = BTreeSet::new();
    let count = u32_of(take(4));
    for _ in 0..count {
        let tag = u32_of(take(4));
        let n = u32_of(take(4)) as usize;
        let hash = take(n);
        let len = u64_of(take(8));
        let priors: Vec<u64> = (0..u32_of(take(4))).map(|_| u64_of(take(8))).collect();
        let member = (tag, hash, len);
        match priors.as_slice() {
            [] => {}
            [0] => {
                covered.insert(member.clone());
            }
            other => panic!("member {member:?} names priors {other:?}"),
        }
        assert!(members.insert(member), "a member is listed twice");
    }
    assert_eq!(members, own, "the job's members are the release's objects");
    let expected: BTreeSet<Object> = own.intersection(&prior_own).cloned().collect();
    assert!(!expected.is_empty() && expected.len() < own.len());
    assert_eq!(covered, expected, "a member names the prior that lists it");
    assert_eq!(u32_of(take(4)), 1, "only the prior with a record is named");
    let n = u32_of(take(4)) as usize;
    assert_eq!(take(n), prior_recipe.hash.0);
    assert_eq!(u64_of(take(8)), 4242);
    assert_eq!(at, job.len());
}
