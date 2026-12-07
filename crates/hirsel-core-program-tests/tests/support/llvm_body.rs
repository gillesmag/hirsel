fn storage_access_tag(ir: &str, name: &str) -> String {
    let label = format!(" = !{{!\"{name}\",");
    let (storage, _) = ir.lines().find_map(|line| line.split_once(&label)).unwrap();
    let access = format!(" = !{{{storage}, {storage}, i64 0}}");
    let tag = ir
        .lines()
        .find_map(|line| line.strip_suffix(&access))
        .unwrap();
    format!("!tbaa {tag}")
}

fn emitted_body<'a>(ir: &'a str, link: &str) -> &'a str {
    [
        ".body",
        ".infallible",
        ".ok",
        ".ok-only",
        ".ok-only.infallible",
        "",
    ]
    .map(|suffix| format!("@{link}{suffix}("))
    .into_iter()
    .find_map(|symbol| {
        let header = ir
            .lines()
            .find(|line| line.starts_with("define ") && line.contains(&symbol))?;
        let (_, definition) = ir.split_once(header)?;
        definition.split_once("\n}").map(|(body, _)| body)
    })
    .unwrap()
}

/// The bulk fills of an emitted body: its `llvm.memset` calls outside the
/// `zero_fill` blocks that zero a new or grown block (provenance slice 2b).
fn bulk_fills(body: &str) -> Vec<&str> {
    let mut zeroing = false;
    body.lines()
        .filter(|line| {
            if let Some(label) = line.strip_suffix(':')
                && !line.starts_with(' ')
            {
                zeroing = label.starts_with("zero_fill");
            }
            !zeroing && line.contains("call void @llvm.memset.p0.i64")
        })
        .collect()
}

// Release passes may fold the increment in the private body or after inlining
// that body in its exported entry. All variants carry the same item digest.
fn counter_folds(folds: &hirsel_llvm_lazy::CounterRangeFolds, symbol: &str) -> usize {
    folds
        .iter()
        .filter_map(|(name, count)| {
            let suffix = name.strip_prefix(symbol.as_bytes())?;
            (suffix.is_empty() || suffix.starts_with(b".")).then_some(count)
        })
        .sum()
}

fn assert_word_twin(bytes: &[u8], symbol: &str, callee: &str) {
    use object::{Object, ObjectSymbol};
    let object = object::File::parse(bytes).unwrap();
    let prefix = if object.format() == object::BinaryFormat::MachO {
        "_"
    } else {
        ""
    };
    let definitions: Vec<_> = object
        .symbols()
        .filter(|s| s.is_definition())
        .filter_map(|s| s.name().ok()?.strip_prefix(prefix))
        .filter(|s| s.starts_with(symbol))
        .collect();
    assert!(
        definitions.iter().any(|name| name.ends_with(".words")),
        "{callee} takes no word path: {definitions:?}"
    );
}
