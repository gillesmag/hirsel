//! HCFG-VALIDATE-1 identity laws the corpus cannot state: they compare the
//! artifacts of related requests.
use crate::tests::request;
use crate::{CheckRequest, Driver, Meter, PackageManifest, package};
use std::path::Path;

fn artifact(source: &str) -> super::Artifact {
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
    let refused: Vec<&str> = product
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
    let [artifact] = product.validation.as_slice() else {
        panic!("one hook, found {}", product.validation.len());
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
