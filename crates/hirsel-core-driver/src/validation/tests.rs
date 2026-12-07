//! HCFG-VALIDATE-1 identity laws the corpus cannot state: they compare the
//! artifacts of related requests.
use crate::tests::request;
use crate::{CheckRequest, Driver, Meter, PackageManifest, package};
use std::path::Path;

/// `source` as module `main` of package `app@1`, checked with core and std,
/// and the directory holding its store, which reads of the product need.
fn product(source: &str) -> (tempfile::TempDir, std::sync::Arc<crate::CheckProduct>) {
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut req = request(source, dir.path());
    req.inputs.packages[0]
        .dependencies
        .extend([package("core"), package("std")]);
    req.inputs
        .packages
        .push(PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap());
    req.inputs
        .packages
        .push(CheckRequest::source_std(&root.join("core/std")).unwrap());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    (dir, product)
}

/// The refusal messages of checking `source` with core and std, and its hook artifacts.
fn check(source: &str) -> (Vec<String>, Vec<super::Artifact>) {
    let (_store, product) = product(source);
    let refused = product
        .diagnostics
        .iter()
        .map(|d| d.message.clone())
        .collect();
    (refused, product.validation.clone())
}

fn artifact(source: &str) -> super::Artifact {
    let (refused, validation) = check(source);
    assert!(refused.is_empty(), "{refused:?}");
    let [artifact] = validation.as_slice() else {
        panic!("one hook, found {}", validation.len());
    };
    assert!(artifact.digests.iter().all(Option::is_some));
    artifact.clone()
}

fn pool(compare: &str, doc: &str) -> String {
    format!(
        "fn ordered(low: u64, high: u64) -> bool {{ low {compare} high }}\n\
         @validate(check_pool)\n\
         type Pool {{\n{doc}    min_conns: u64,\n    max_conns: u64,\n}}\n\
         fn check_pool(p: Pool, mut c: std.data.Check[Pool]) -> () {{\n\
         \x20   if !ordered(p.min_conns, p.max_conns) {{\n\
         \x20       let low = std.data.path(p, \"min_conns\")\n\
         \x20       let high = std.data.path(p, \"max_conns\")\n\
         \x20       std.data.issue(mut c, \"pool.order\", \"min_conns must be at most max_conns\", low, Some(high))\n\
         \x20   }}\n}}\n"
    )
}

/// The hook's only use of `<=` is in a helper it calls. An identity that
/// covered the hook's own body alone would let a reader keep a stale verdict
/// after the helper changed, so the helper's code must reach the digest. A
/// comment on a field changes no code: only the source map, which carries the
/// field's position, may differ.
#[test]
fn helper_code_changes_the_artifact_and_a_comment_changes_only_the_source_map() {
    let base = artifact(&pool("<=", ""));
    let helper = artifact(&pool("<", ""));
    let documented = artifact(&pool("<=", "    /// The smallest pool the owner opens.\n"));
    assert_ne!(base.digests, helper.digests);
    assert_eq!(base.digests, documented.digests);
    assert_ne!(base.source_map.digest, documented.source_map.digest);
}

/// The closed call graph takes in every function a member names, so a hook
/// may call through the std codec, whose encoder and decoder are described
/// functions called by value. A walk that refused every call through a value
/// refuses this hook. The codecs are derived, a record's and a sum's, and a
/// derived codec's describer reaches `code.revision` through
/// `std.codec.schema_of`: a walk that refused every closed-list function
/// refuses this hook too (6316).
#[test]
fn a_hook_that_round_trips_its_value_through_the_std_codec_is_admitted() {
    artifact(
        "type Shade: codec = Dark | Light(u64)\n\
         fn same_shade(a: Shade, b: Shade) -> bool {\n\
         \x20   match a {\n\
         \x20       Dark => match b { Dark => true, Light(_) => false },\n\
         \x20       Light(x) => match b { Dark => false, Light(y) => x == y },\n\
         \x20   }\n}\n\
         @validate(check_coded)\n\
         type Coded: codec { n: u64, shade: Shade }\n\
         fn check_coded(p: Coded, mut c: std.data.Check[Coded]) -> () {\n\
         \x20   let rows: std.codec.Codec[Coded] = std.codec.of()\n\
         \x20   let mut out: Bytes = list.new()\n\
         \x20   let same = match std.codec.encode(rows, mut out, p) {\n\
         \x20       Ok(_) => match std.codec.decode(rows, out) {\n\
         \x20           Ok(back) => back.n == p.n && same_shade(back.shade, p.shade),\n\
         \x20           Error(_) => false,\n\
         \x20       },\n\
         \x20       Error(_) => false,\n\
         \x20   }\n\
         \x20   if !same {\n\
         \x20       std.data.issue(mut c, \"coded.trip\", \"the value does not round-trip\", std.data.path(p, \"n\"), None)\n\
         \x20   }\n}\n",
    );
}

/// HCFG-VALIDATE-1 admits `code.revision` and no other closed-list function.
/// `check_read` reads a revision and then draws a process-unique identity in
/// the same body. A walk that stopped looking at a function once it admitted
/// the revision read would admit the hook.
#[test]
fn a_hook_reading_a_revision_is_still_refused_for_a_later_closed_call() {
    let (refused, _) = check(
        "fn own(n: u64) -> u64 { n }\n\
         @validate(check_read)\n\
         type Read { n: u64 }\n\
         fn check_read(p: Read, mut c: std.data.Check[Read]) -> () {\n\
         \x20   let d = code.describe(own)\n\
         \x20   let _ = code.revision(d)\n\
         \x20   let _ = unique.new()\n}\n",
    );
    let [refusal] = refused.as_slice() else {
        panic!("one refusal, found {refused:?}");
    };
    assert!(
        refusal.contains("it reaches unique.new, on the closed list, in "),
        "{refusal}"
    );
}

/// `stamp` draws a process-unique identity, and the hook reaches it only
/// through a descriptor that `described` makes and `run` calls by value. A
/// walk that admitted calls through values but did not follow descriptors
/// would admit the hook, and two decodes of the same bytes would differ.
#[test]
fn a_hook_reaching_a_refused_function_only_through_a_descriptor_is_refused() {
    let (refused, _) = check(
        "fn stamp(n: u64) -> u64 {\n\
         \x20   let _ = unique.new()\n\
         \x20   n\n}\n\
         fn described() -> StaticFn[fn(u64) -> u64] { code.describe(stamp) }\n\
         fn run(s: StaticFn[fn(u64) -> u64], n: u64) -> u64 { (code.callable(s))(n) }\n\
         @validate(check_stamped)\n\
         type Stamped { n: u64 }\n\
         fn check_stamped(p: Stamped, mut c: std.data.Check[Stamped]) -> () {\n\
         \x20   let _ = run(described(), p.n)\n}\n",
    );
    let [refusal] = refused.as_slice() else {
        panic!("one refusal, found {refused:?}");
    };
    // The path runs from the offending function back to the hook, through the
    // callable that `code.callable` makes of the descriptor.
    let path: Vec<&str> = refusal
        .split(", in ")
        .nth(1)
        .unwrap_or_default()
        .split(" called by ")
        .map(|f| f.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(
        path,
        [
            "stamp",
            "stamp$callable[fn(u64) -> u64]",
            "described",
            "check_stamped"
        ],
        "{refusal}"
    );
}

/// PACK-3 `evaluate`: the worker's adapter over the std codec is admitted
/// under the hook rule and runs on the hook executor. `spin(n)` returns
/// `n + 1`, and a u64 is its 8-byte little-endian word (SEM-10), so 41 gives
/// 42. A run returns with exactly the steps it takes as its limit and stops
/// with one fewer, and each loop cycle adds the same positive count.
#[test]
fn an_evaluate_adapter_is_admitted_and_its_step_limit_is_exact() {
    use hirsel_core_eval::validate::{Evaluated, evaluate};
    let (_store, product) = product(
        "fn spin(n: u64) -> u64 {\n\
         \x20   let mut i: u64 = 0\n\
         \x20   while i < n {\n\
         \x20       i += 1\n\
         \x20   }\n\
         \x20   i + 1\n}\n\
         pub fn run(input: Bytes) -> Bytes { std.guest.adapt(spin, input) }\n",
    );
    assert!(product.diagnostics.is_empty(), "{:?}", product.diagnostics);
    let target = hirsel_core_layout::BuildTarget::Native(crate::host::HOST_TARGET);
    let adapter = hirsel_core_ids::DefPath::from_full("app@1/main/run").unwrap();
    let run = |n: u64, steps: u64| {
        let (module, entry) = product.evaluate_code(&adapter, target).unwrap();
        evaluate(module, entry, n.to_le_bytes().to_vec(), steps, 1 << 20)
    };
    let (value, taken) = run(41, 1 << 30);
    assert_eq!(value, Evaluated::Returned(42u64.to_le_bytes().to_vec()));
    assert_eq!(
        run(41, taken),
        (Evaluated::Returned(42u64.to_le_bytes().to_vec()), taken)
    );
    assert_eq!(run(41, taken - 1).0, Evaluated::OutOfTime);
    let cost: Vec<u64> = (0..4).map(|n| run(n, 1 << 30).1).collect();
    let cycle = cost[1] - cost[0];
    assert!(cycle > 0);
    assert_eq!([cost[2] - cost[1], cost[3] - cost[2]], [cycle, cycle]);
    assert_eq!(taken, cost[0] + 41 * cycle);
    // Input that does not decode fails the guest.
    let (module, entry) = product.evaluate_code(&adapter, target).unwrap();
    let (short, _) = evaluate(module, entry, vec![1, 2, 3], 1 << 30, 1 << 20);
    assert!(matches!(short, Evaluated::Failed(_)), "{short:?}");
}

/// HCFG-VALIDATE-1 and PACK-3 `evaluate` admit `code.revision`, and the hook
/// executor assembles code without revisions (PROG-9): a read gives `None`
/// for the guest's own function and, for `float.widen`, which the compiler
/// implements, the builtin revision from the compiler's table. The guest's
/// argument is a derived record and its result a derived sum, so both derived
/// codecs run through the adapter. `Span`'s storage fingerprint needs its
/// `via` functions' revisions, so it is `None`: `schema_of` takes its
/// unavailable branch and the guest goes on. Encodings by SEM-10: the record
/// is its fields in order (`Inline[u8, 32]` is its 32 bytes, a u64 its
/// little-endian word), and a sum is its tag as a little-endian u32 and then
/// the payload. Before 6316 every derived codec was refused with
/// `it reaches code.revision, on the closed list`.
#[test]
fn an_evaluated_guest_reads_revisions_without_a_revision_table() {
    use hirsel_core_eval::validate::{Evaluated, evaluate};
    let (_store, product) = product(
        "type Probe: codec { widen: Inline[u8, 32], n: u64 }\n\
         type Seen: codec = Matched(u64) | Own | Widen | Stored\n\
         type Span: codec via Probe(to: span_to, from: span_from) { p: Probe }\n\
         fn span_to(s: Span) -> View[Probe] in s { view s.p }\n\
         fn span_from(take p: Probe) -> Result[Span, ()] { Ok(Span(p)) }\n\
         fn own(n: u64) -> u64 { n }\n\
         fn probe(p: Probe) -> Seen {\n\
         \x20   let mine = code.describe(own)\n\
         \x20   if let Some(_) = code.revision(mine) {\n\
         \x20       return Own\n\
         \x20   }\n\
         \x20   let widen = code.describe(float.widen)\n\
         \x20   let Some(r) = code.revision(widen) else {\n\
         \x20       return Widen\n\
         \x20   }\n\
         \x20   if list.len(r) != 32 {\n\
         \x20       return Widen\n\
         \x20   }\n\
         \x20   for i in 0u64 .. 32 {\n\
         \x20       if r[i] != p.widen[i] {\n\
         \x20           return Widen\n\
         \x20       }\n\
         \x20   }\n\
         \x20   let spans: std.codec.Codec[Span] = std.codec.of()\n\
         \x20   if let Some(_) = std.codec.fingerprint(spans) {\n\
         \x20       return Stored\n\
         \x20   }\n\
         \x20   Matched(p.n + 1)\n}\n\
         pub fn run(input: Bytes) -> Bytes { std.guest.adapt(probe, input) }\n",
    );
    assert!(product.diagnostics.is_empty(), "{:?}", product.diagnostics);
    let target = hirsel_core_layout::BuildTarget::Native(crate::host::HOST_TARGET);
    let adapter = hirsel_core_ids::DefPath::from_full("app@1/main/run").unwrap();
    let widen = hirsel_core_ir::Identity::plain(hirsel_core_ids::DefPath::core("float.widen"));
    let widen = hirsel_core_ir::code_revision(hirsel_core_ir::builtin_address(&widen).unwrap());
    let mut input = widen.0.to_vec();
    input.extend_from_slice(&41u64.to_le_bytes());
    let (module, entry) = product.evaluate_code(&adapter, target).unwrap();
    let (value, _) = evaluate(module, entry, input, 1 << 30, 1 << 20);
    let mut matched = 0u32.to_le_bytes().to_vec();
    matched.extend_from_slice(&42u64.to_le_bytes());
    assert_eq!(value, Evaluated::Returned(matched));
}

/// The host leg of the `core/std/tests/data_validate.hirsel` report corpus:
/// the corpus's own types and hooks, compiled here, read by the host reader
/// on the installed canonical evaluator with each hook's shipped artifact.
/// Each case states the same oracle as its guest case (the price schedule and
/// admission order in docs/spec/hcfg.md, applied by hand to the document).
mod host_corpus {
    use super::*;
    use hirsel_data::{Descriptor, Limits, Outcome, Report};

    #[derive(Debug, PartialEq)]
    enum Verdict {
        Ok,
        Invalid,
        Fault,
        Steps,
        Bytes,
        Activations,
    }

    fn limits() -> Limits {
        Limits {
            input_bytes: 1048576,
            depth: 64,
            nodes: 131072,
            collection: 65536,
            decoded_bytes: 4194304,
            comparison_bytes: 16777216,
            diagnostics: 8,
            validation_steps: 4194304,
            validation_bytes: 65536,
        }
    }

    struct Corpus(std::collections::HashMap<&'static str, Descriptor>);

    /// The corpus's witnessed roots; `Tree` carries `Leaf`'s hook.
    const TYPES: [&str; 9] = [
        "Port", "Bag", "Pair", "Spin", "Grow", "Deep", "Tree", "Many", "Trap",
    ];

    impl Corpus {
        fn compile() -> Self {
            hirsel_core_eval::validate::install();
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            // The corpus is a std test, which names std modules without the
            // `std.` a dependent package writes.
            let corpus =
                std::fs::read_to_string(root.join("core/std/tests/data_validate.hirsel")).unwrap();
            let mut source = ["data", "list", "string", "result"]
                .iter()
                .fold(corpus, |s, m| {
                    s.replace(&format!(" {m}."), &format!(" std.{m}."))
                        .replace(&format!("({m}."), &format!("(std.{m}."))
                });
            for ty in TYPES {
                source.push_str(&format!(
                    "pub fn witness_{ty}() -> std.data.Witness[{ty}] {{ std.data.witness(\"app\") }}\n"
                ));
            }
            let dir = tempfile::tempdir().unwrap();
            let mut req = request(&source, dir.path());
            req.inputs.packages[0]
                .dependencies
                .extend([package("core"), package("std")]);
            req.inputs.packages.push(
                PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap(),
            );
            req.inputs
                .packages
                .push(CheckRequest::source_std(&root.join("core/std")).unwrap());
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(req, &mut Meter::new(false))
                .unwrap();
            assert!(product.diagnostics.is_empty(), "{:?}", product.diagnostics);
            let target = hirsel_core_layout::BuildTarget::Native(crate::host::HOST_TARGET);
            let mut schemas = std::collections::HashMap::new();
            for ty in TYPES {
                let path = hirsel_core_ids::DefPath::from_full(&format!("app@1/main/witness_{ty}"))
                    .unwrap();
                let (witness, rules) = product.witness_artifact(&path, target).unwrap();
                schemas.insert(ty, Descriptor::validated(&witness, rules).unwrap());
            }
            Self(schemas)
        }

        fn read(
            &self,
            ty: &str,
            source: &str,
            limits: Limits,
        ) -> Result<serde_json::Value, Report> {
            hirsel_data::decode(source.as_bytes(), &[&self.0[ty]], limits).map(|d| d.value)
        }

        fn verdict(&self, ty: &str, source: &str, steps: u64, bytes: u64) -> Verdict {
            let limits = Limits {
                validation_steps: steps,
                validation_bytes: bytes,
                ..limits()
            };
            match self.read(ty, source, limits) {
                Ok(_) => Verdict::Ok,
                Err(e) => match e.outcome {
                    Outcome::Invalid => Verdict::Invalid,
                    Outcome::ValidatorFault(_) => Verdict::Fault,
                    Outcome::Limit("validation_steps") => Verdict::Steps,
                    Outcome::Limit("validation_bytes") => Verdict::Bytes,
                    Outcome::Limit("activations") => Verdict::Activations,
                    other => panic!("{ty} {source}: {other:?}"),
                },
            }
        }

        /// The fewest steps (or bytes) that admit the document, after
        /// checking that one fewer stops at that limit.
        fn need(&self, ty: &str, source: &str, kind: Verdict) -> u64 {
            let at = |n| match kind {
                Verdict::Steps => self.verdict(ty, source, n, 65536),
                _ => self.verdict(ty, source, 4194304, n),
            };
            let (mut lo, mut hi) = (0, 1048576);
            while lo + 1 < hi {
                let mid = lo + (hi - lo) / 2;
                if at(mid) == Verdict::Ok {
                    hi = mid
                } else {
                    lo = mid
                }
            }
            assert_eq!(at(hi - 1), kind, "{ty} {source}");
            hi
        }
    }

    /// Every guest case of the corpus, on the host reader. Bugs: a host
    /// reader that publishes a value its hook rejects, prices transfer or
    /// comparison differently from the guest, leaves a loop, allocation or
    /// recursion unmetered, runs a hook once per type, keeps issues past the
    /// cap, lets a trap escape, or keeps steps after a refusal.
    #[test]
    fn host_reader_matches_the_guest_report_corpus() {
        use Verdict::*;
        let c = Corpus::compile();
        let l = limits();
        // no_invalid_escape
        assert_eq!(c.read("Port", "app.Port(n: 7)", l).unwrap()["n"], "7");
        let e = c.read("Port", "app.Port(n: 101)", l).unwrap_err();
        assert_eq!(
            (e.outcome.clone(), e.truncated, e.issues.len()),
            (Outcome::Invalid, false, 1)
        );
        let issue = &e.issues[0];
        assert_eq!(
            (issue.code.as_str(), issue.path.as_slice()),
            ("port.range", &["n".to_owned()][..])
        );
        assert_eq!((issue.primary.span.start, issue.primary.span.end), (12, 15));
        // transfer_prices: each u64 element adds eight transfer steps and bytes.
        let bag = [
            "app.Bag(xs: [1])",
            "app.Bag(xs: [1, 2])",
            "app.Bag(xs: [1, 2, 3])",
        ];
        let s: Vec<u64> = bag.iter().map(|d| c.need("Bag", d, Steps)).collect();
        let b: Vec<u64> = bag.iter().map(|d| c.need("Bag", d, Bytes)).collect();
        assert_eq!(
            (s[1] - s[0], s[2] - s[1], b[1] - b[0], b[2] - b[1]),
            (8, 8, 8, 8)
        );
        assert_eq!(c.verdict("Bag", bag[0], 0, 4194304), Steps);
        // comparison_prices: one more shared byte adds two transfer and two compared bytes.
        let pair = |n: usize| {
            let x = "x".repeat(n);
            format!("app.Pair(a: \"{x}y\", b: \"{x}z\")")
        };
        let p: Vec<u64> = (8..11).map(|n| c.need("Pair", &pair(n), Steps)).collect();
        assert_eq!((p[1] - p[0], p[2] - p[1]), (4, 4));
        // looping_rule: each turn costs the same steps; an endless one stops.
        let spin: Vec<u64> = (1..4)
            .map(|n| c.need("Spin", &format!("app.Spin(n: {n})"), Steps))
            .collect();
        assert!(spin[1] > spin[0] && spin[2] - spin[1] == spin[1] - spin[0]);
        assert_eq!(
            c.verdict("Spin", "app.Spin(n: 1152921504606846976)", 65536, 4194304),
            Steps
        );
        // allocating_rule: one more u64 of capacity is eight more bytes.
        let grow: Vec<u64> = (4..7)
            .map(|n| c.need("Grow", &format!("app.Grow(n: {n})"), Bytes))
            .collect();
        assert_eq!((grow[1] - grow[0], grow[2] - grow[1]), (8, 8));
        assert_eq!(
            c.verdict("Grow", "app.Grow(n: 1048576)", 4194304, 4194304),
            Bytes
        );
        // recursive_rule: n = 62 fills the 64 activations, n = 63 needs a 65th.
        assert_eq!(c.verdict("Deep", "app.Deep(n: 62)", 4194304, 4194304), Ok);
        assert_eq!(
            c.verdict("Deep", "app.Deep(n: 63)", 4194304, 4194304),
            Activations
        );
        // nested_occurrences: each zero leaf is its own issue, in document order.
        let tree = c
            .read("Tree", "app.Tree(leaves: [Leaf(n: 1), Leaf(n: 2)])", l)
            .unwrap();
        assert_eq!(
            (&tree["leaves"][0]["n"], &tree["leaves"][1]["n"]),
            (&"1".into(), &"2".into())
        );
        let e = c
            .read(
                "Tree",
                "app.Tree(leaves: [Leaf(n: 1), Leaf(n: 0), Leaf(n: 2), Leaf(n: 0)])",
                l,
            )
            .unwrap_err();
        let starts: Vec<_> = e
            .issues
            .iter()
            .map(|i| (i.code.as_str(), i.primary.span.start))
            .collect();
        assert_eq!(
            (e.outcome, starts),
            (Outcome::Invalid, vec![("leaf.zero", 38), ("leaf.zero", 62)])
        );
        // issue_overflow: the cap keeps the first two, in order, and truncates.
        let e = c
            .read(
                "Many",
                "app.Many(n: 1)",
                Limits {
                    diagnostics: 2,
                    ..l
                },
            )
            .unwrap_err();
        let codes: Vec<_> = e.issues.iter().map(|i| i.code.as_str()).collect();
        assert_eq!(
            (e.outcome, e.truncated, codes),
            (Outcome::Invalid, true, vec!["many.a", "many.b"])
        );
        // trap_is_a_fault
        match c.read("Trap", "app.Trap(n: 0)", l).unwrap_err().outcome {
            Outcome::ValidatorFault(site) => {
                assert!(site.source.ends_with("check_trap"), "{site:?}")
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(c.verdict("Trap", "app.Trap(n: 5)", 4194304, 4194304), Ok);
        assert_eq!(
            c.verdict("Trap", "app.Trap(n: 10)", 4194304, 4194304),
            Invalid
        );
        // refusals_refund: after each kind of refusal the passing document
        // needs exactly the steps and bytes it needed before.
        let pass = "app.Deep(n: 3)";
        let (steps, bytes) = (c.need("Deep", pass, Steps), c.need("Deep", pass, Bytes));
        assert_eq!(
            c.verdict("Deep", "app.Deep(n: 63)", 4194304, 65536),
            Activations
        );
        assert_eq!(c.verdict("Deep", pass, steps - 1, 65536), Steps);
        assert_eq!(c.verdict("Deep", pass, 4194304, 64), Bytes);
        assert_eq!(c.verdict("Trap", "app.Trap(n: 0)", 4194304, 65536), Fault);
        assert_eq!(c.verdict("Many", "app.Many(n: 1)", 4194304, 65536), Invalid);
        assert_eq!(
            c.verdict("Spin", "app.Spin(n: 1152921504606846976)", 4096, 65536),
            Steps
        );
        assert_eq!(
            (c.need("Deep", pass, Steps), c.need("Deep", pass, Bytes)),
            (steps, bytes)
        );
    }
}

#[test]
fn guest_checked_cache_reuses_code_across_inputs_and_rechecks_edits() {
    use crate::guest_cache::GuestCache;
    use crate::{ContentHash, ExportSelection};
    use hirsel_core_eval::validate::{Evaluated, evaluate};

    let dir = tempfile::tempdir().unwrap();
    let accepted = dir.path().join("accepted");
    std::fs::create_dir(&accepted).unwrap();
    let adapter = hirsel_core_ids::DefPath::from_full("app@1/main/run").unwrap();
    let selection =
        ExportSelection::plain(hirsel_core_ids::DefPath::from_full("app@1/main/add").unwrap());
    let source = "const DELTA: u64 = 1u64\n        pub fn add(n: u64) -> u64 { n + DELTA }\n        pub fn run(input: Bytes) -> Bytes { std.guest.adapt(add, input) }\n";
    let run = |call: usize, source: &str, input: u64, output: u64, hit: bool| {
        let scratch = dir.path().join(call.to_string());
        let staging = scratch.join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let mut request = request(source, &scratch);
        let mut libraries = CheckRequest::library_request(None, &scratch).unwrap();
        request.inputs.packages[0]
            .dependencies
            .extend([package("core"), package("std")]);
        request
            .inputs
            .packages
            .append(&mut libraries.inputs.packages);
        let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
        let mut meter = Meter::new(false);
        let cache = GuestCache::new(
            (accepted.clone(), staging.clone()),
            16 << 20,
            &driver,
            &mut request,
            &selection,
            ContentHash::of_bytes(b"fn(u64)->u64"),
            &mut meter,
        )
        .unwrap();
        let (module, entry) = cache.load(&mut meter).unwrap_or_else(|| {
            let product = driver
                .check_pack_exports(request, std::slice::from_ref(&selection), &mut meter)
                .unwrap();
            assert!(product.accepted(), "{:?}", product.diagnostics);
            meter.finish("module/check");
            let code = product
                .evaluate_code(&adapter, crate::host::HOST_TARGET.into())
                .unwrap();
            cache.stage(&code, &mut meter);
            code
        });
        let (result, _) = evaluate(
            module,
            entry,
            input.to_le_bytes().to_vec(),
            1 << 20,
            1 << 20,
        );
        assert_eq!(result, Evaluated::Returned(output.to_le_bytes().to_vec()));
        let saw = |stage| meter.result.stages.iter().any(|row| row.name == stage);
        assert_eq!(saw("module/checked-cache hit"), hit);
        assert_eq!(saw("module/checked-cache miss"), !hit);
        assert_eq!(saw("module/check"), !hit);
        for entry in std::fs::read_dir(staging).unwrap() {
            let entry = entry.unwrap();
            let path = accepted.join(entry.file_name());
            if path.exists() {
                std::fs::remove_dir_all(&path).unwrap();
            }
            std::fs::rename(entry.path(), path).unwrap();
        }
    };
    run(0, source, 41, 42, false);
    run(1, source, 8, 9, true);
    let edited = source.replacen("1u64", "2u64", 1);
    run(2, &edited, 8, 10, false);
    run(3, source, 7, 8, true);
    for entry in std::fs::read_dir(&accepted).unwrap() {
        std::fs::write(entry.unwrap().path().join("adapter"), b"truncated").unwrap();
    }
    run(4, source, 3, 4, false);
    run(5, source, 4, 5, true);
}

/// C2-03 bug law: a worker killed mid-stage leaves a keyed directory (empty or
/// holding a torn `adapter`) inside `staged`. Subsequent `stage` calls for the
/// same key must repair that directory and atomically publish a valid record
/// rather than failing on `create_dir`'s `AlreadyExists`, and a persistent
/// write failure must be recorded on the meter instead of silently swallowed.
#[test]
fn guest_checked_cache_recovers_from_killed_staging_dir_and_meters_failures() {
    use crate::guest_cache::GuestCache;
    use crate::{ContentHash, ExportSelection};
    use hirsel_core_eval::validate::{Evaluated, evaluate};

    let dir = tempfile::tempdir().unwrap();
    let accepted = dir.path().join("accepted");
    let staging = dir.path().join("staging");
    std::fs::create_dir_all(&accepted).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    let adapter = hirsel_core_ids::DefPath::from_full("app@1/main/run").unwrap();
    let selection =
        ExportSelection::plain(hirsel_core_ids::DefPath::from_full("app@1/main/add").unwrap());
    let source = "const DELTA: u64 = 1u64\n        pub fn add(n: u64) -> u64 { n + DELTA }\n        pub fn run(input: Bytes) -> Bytes { std.guest.adapt(add, input) }\n";

    let build_cache = |scratch: &std::path::Path, staging_dir: &std::path::Path| {
        std::fs::create_dir_all(scratch).unwrap();
        let mut req = request(source, scratch);
        let mut libraries = CheckRequest::library_request(None, scratch).unwrap();
        req.inputs.packages[0]
            .dependencies
            .extend([package("core"), package("std")]);
        req.inputs.packages.append(&mut libraries.inputs.packages);
        let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
        let mut meter = Meter::new(false);
        let cache = GuestCache::new(
            (accepted.clone(), staging_dir.to_path_buf()),
            16 << 20,
            &driver,
            &mut req,
            &selection,
            ContentHash::of_bytes(b"fn(u64)->u64"),
            &mut meter,
        )
        .unwrap();
        let product = driver
            .check_pack_exports(req, std::slice::from_ref(&selection), &mut meter)
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let code = product
            .evaluate_code(&adapter, crate::host::HOST_TARGET.into())
            .unwrap();
        (cache, code)
    };

    // First, learn the exact keyed directory name by staging once into a clean dir.
    let (cache, code) = build_cache(&dir.path().join("scratch0"), &staging);
    let mut meter = Meter::new(false);
    cache.stage(&code, &mut meter);
    let key_name = std::fs::read_dir(&staging)
        .unwrap()
        .next()
        .expect("initial stage wrote an entry")
        .unwrap()
        .file_name();
    let poisoned = staging.join(&key_name);

    // Idempotent when a valid staged record already exists.
    cache.stage(&code, &mut meter);
    assert!(
        !meter
            .result
            .stages
            .iter()
            .any(|row| row.name == "module/checked-cache stage-failed"),
        "valid pre-existing staged entry should not report stage failure"
    );

    // Case 1: worker killed right after `create_dir` -> empty keyed directory.
    std::fs::remove_dir_all(&poisoned).unwrap();
    std::fs::create_dir(&poisoned).unwrap();
    cache.stage(&code, &mut meter);
    assert!(
        poisoned.join("adapter").is_file(),
        "empty leftover staging dir poisoned the key"
    );

    // Case 2: worker killed mid-write -> torn `adapter` inside keyed directory.
    std::fs::write(poisoned.join("adapter"), b"torn").unwrap();
    cache.stage(&code, &mut meter);

    // Promote and verify the repaired entry loads and evaluates cleanly.
    std::fs::rename(&poisoned, accepted.join(&key_name)).unwrap();
    let (module, entry) = cache
        .load(&mut meter)
        .expect("repaired staged entry must load after promotion");
    let (result, _) = evaluate(
        module,
        entry,
        41u64.to_le_bytes().to_vec(),
        1 << 20,
        1 << 20,
    );
    assert_eq!(result, Evaluated::Returned(42u64.to_le_bytes().to_vec()));

    // Case 3: persistent write failure (non-directory staging root) is metered.
    let blocked = dir.path().join("not-a-dir");
    std::fs::write(&blocked, b"blocker").unwrap();
    let (blocked_cache, _) = build_cache(&dir.path().join("scratch1"), &blocked);
    let mut fail_meter = Meter::new(false);
    blocked_cache.stage(&code, &mut fail_meter);
    assert!(
        fail_meter
            .result
            .stages
            .iter()
            .any(|row| row.name == "module/checked-cache stage-failed"),
        "persistent stage failure must be recorded on the meter"
    );
}
