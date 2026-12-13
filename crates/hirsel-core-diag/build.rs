#[path = "../../core/front/support/cases.rs"]
mod cases;
#[path = "src/production.rs"]
mod production;
#[path = "src/catalogue_source.rs"]
mod source;
use cases::DiagnosticExpectation;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
};

struct Example {
    path: String,
    source: String,
    assertions: Vec<String>,
}

fn examples(repo: &Path) -> io::Result<BTreeMap<(String, String), Example>> {
    let mut examples: BTreeMap<(String, String), Example> = BTreeMap::new();
    for file in cases::files(&repo.join("core/front/cases"))? {
        let source = fs::read_to_string(&file)?;
        let expectations: Vec<_> = cases::expectations(&source)
            .filter_map(|text| {
                let words: Vec<_> = text.split_whitespace().collect();
                DiagnosticExpectation::parse(text, &words)
            })
            .collect();
        let mut refusals: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for expectation in &expectations {
            if let DiagnosticExpectation::Refuse { rule, at } = expectation {
                refusals.entry(rule).or_default().insert(at);
            }
        }
        let path = file.strip_prefix(repo).unwrap().to_str().unwrap();
        for (rule, sites) in refusals {
            let mut shapes = BTreeSet::from([String::new()]);
            for expectation in &expectations {
                match expectation {
                    DiagnosticExpectation::Compared {
                        head,
                        declared,
                        required,
                    } => {
                        if let Some((id, at)) = head.split_once(" at ")
                            && id == rule
                            && sites.contains(at)
                        {
                            shapes.insert(format!("{declared} | {required}"));
                        }
                    }
                    DiagnosticExpectation::Shape {
                        rule: id,
                        at,
                        shape,
                    } if *id == rule && sites.contains(at) => {
                        shapes.insert((*shape).to_owned());
                    }
                    _ => {}
                }
            }
            let assertions: Vec<_> = expectations
                .iter()
                .filter_map(|expectation| {
                    let site = match *expectation {
                        DiagnosticExpectation::Refuse { rule, at }
                        | DiagnosticExpectation::Cause { rule, at, .. }
                        | DiagnosticExpectation::Message { rule, at, .. }
                        | DiagnosticExpectation::Shape { rule, at, .. } => (rule, at),
                        DiagnosticExpectation::Compared { head, .. } => head.split_once(" at ")?,
                    };
                    (site.0 == rule && sites.contains(site.1)).then(|| expectation.to_string())
                })
                .collect();
            for shape in shapes {
                let key = (rule.to_owned(), shape);
                if examples.get(&key).is_some_and(|old| {
                    (old.source.len(), old.path.as_str()) <= (source.len(), path)
                }) {
                    continue;
                }
                examples.insert(
                    key,
                    Example {
                        path: path.to_owned(),
                        source: source.clone(),
                        assertions: assertions.clone(),
                    },
                );
            }
        }
    }
    Ok(examples)
}

fn main() {
    let repo = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let spec = repo.join("docs/spec");
    println!("cargo:rerun-if-changed={}", spec.display());
    println!(
        "cargo:rerun-if-changed={}",
        repo.join("core/front/cases").display()
    );
    let rules = source::read(&spec).expect("read current-spec diagnostic catalogue");
    let examples = examples(&repo).expect("read front-end cases");
    for crate_name in [
        "hirsel-core-syntax",
        "hirsel-core-resolve",
        "hirsel-core-front",
    ] {
        println!(
            "cargo:rerun-if-changed={}",
            repo.join("crates").join(crate_name).join("src").display()
        );
    }
    let uncovered: Vec<_> = production::rules(&repo)
        .into_iter()
        .filter(|id| {
            !rules.iter().any(|rule| rule.id == *id)
                || !examples.contains_key(&(id.clone(), String::new()))
        })
        .collect();
    assert!(
        uncovered.is_empty(),
        "production rules without a spec heading and asserted example: {uncovered:?}"
    );
    let mut generated = String::from("pub static RULES: &[Rule] = &[\n");
    for rule in &rules {
        generated.push_str(&format!(
            "Rule {{ id: {:?}, title: {:?}, spec_file: {:?}, anchor: {:?}, statement: {:?} }},\n",
            rule.id, rule.title, rule.spec_file, rule.anchor, rule.statement
        ));
    }
    generated.push_str("];\n");
    let language = fs::read_to_string(spec.join("language.md")).expect("language spec");
    generated.push_str("static CALL_RULES: &[(&str,Rule)] = &[\n");
    for (shape, start, end) in [
        (
            "call.arity",
            "A call has exactly one argument",
            " A call\nfinds its type parameters",
        ),
        (
            "call.shared_type",
            "A parameter determined twice",
            " An argument\nwhose type differs",
        ),
        (
            "call.waits",
            "A callable fits a callable type",
            " A callable that does not fit",
        ),
        (
            "call.parameter_mode",
            "A callable fits a callable type",
            " A callable that does not fit",
        ),
    ] {
        let start = language.find(start).expect("call passage start");
        let (passage, _) = language[start..].split_once(end).expect("call passage end");
        let passage = passage.split_whitespace().collect::<Vec<_>>().join(" ");
        for rule in &rules {
            if examples.contains_key(&(rule.id.clone(), shape.to_owned())) {
                writeln!(generated,"({shape:?}, Rule {{ id: {:?}, title: {:?}, spec_file: {:?}, anchor: {:?}, statement: {passage:?} }}),",rule.id,rule.title,rule.spec_file,rule.anchor).unwrap();
            }
        }
    }
    generated.push_str("];\n");
    generated.push_str("static EXAMPLES: &[((&str, &str), Example)] = &[\n");
    for ((id, shape), example) in examples {
        writeln!(
            generated,
            "(({id:?}, {shape:?}), Example {{ path: {:?}, source: {:?}, assertions: &{:?} }}),",
            example.path, example.source, example.assertions
        )
        .unwrap();
    }
    generated.push_str("];\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("catalogue.rs"),
        generated,
    )
    .unwrap();
}
