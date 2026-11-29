//! Build the invocation adapters as ordinary checked Hirsel. The function item
//! infers the closed argument and result types, including private nominal types.
use super::*;
use hirsel_core_front::Mode;
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest, PackageNamespace};
use std::fmt::Write;

pub(super) fn install(
    request: &mut CheckRequest,
    subject: &PackageId,
    exports: &[ComputeExport],
) -> BTreeMap<DefPath, Identity> {
    let mut package = crate::package("hirsel.compute/frames");
    while request.inputs.packages.iter().any(|p| p.package == package) {
        package.name.push('_');
    }
    let mut source = include_str!("frame.hirsel").to_owned();
    let mut entries = BTreeMap::new();
    for (i, export) in exports.iter().enumerate() {
        let entry = format!("entry_{i}");
        adapter(&mut source, i, &entry, export);
        let mut path = export.definition.clone();
        path.0.package = package.clone();
        path.0.modules = vec!["frame".into()];
        path.0.name = entry;
        entries.insert(export.definition.clone(), Identity::plain(path));
    }
    let std = crate::package("std");
    request.inputs.packages.push(PackageManifest {
        package,
        sources: vec![ModuleSource {
            modules: vec!["frame".into()],
            file: "frame.hirsel".into(),
            foreign: None,
            signatures: false,
            captured: Some(CapturedSource {
                bytes: source.into_bytes().into(),
                name: Some("frame.hirsel".into()),
                test: false,
            }),
        }],
        dependencies: [crate::package("core"), std.clone(), subject.clone()]
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        namespace: Some(PackageNamespace {
            version: None,
            root: None,
            foreign: ContentHash::default(),
            authority: vec![],
            published_bindings: BTreeMap::new(),
            foreign_inputs: BTreeMap::new(),
            program_exports: BTreeMap::new(),
            aliases: [("subject".into(), subject.clone()), ("std".into(), std)].into(),
        }),
        toolchain: false,
    });
    entries
}

pub(super) fn metadata(entry: &Identity) -> Identity {
    let mut id = entry.clone();
    id.definition.0.name.push_str("_identity");
    id
}

fn adapter(out: &mut String, id: usize, entry: &str, export: &ComputeExport) {
    let mut generics = Vec::new();
    let mut parameters = Vec::new();
    let mut arguments = Vec::new();
    let mut reads = String::new();
    let mut types = Vec::new();
    for (i, mode) in export.modes.iter().enumerate() {
        let prefix = match mode {
            Mode::View => "",
            Mode::Take => "take ",
            Mode::Bytes => "bytes ",
            Mode::Steps => "steps ",
            Mode::Mut => unreachable!("mutable export parameter"),
        };
        let ty = if matches!(mode, Mode::Bytes | Mode::Steps) {
            "u64".into()
        } else {
            generics.push(format!("A{i}: codec"));
            format!("A{i}")
        };
        types.push(ty.clone());
        parameters.push(format!("{prefix}{ty}"));
        arguments.push(format!("{prefix}a{i}"));
        writeln!(
            reads,
            "let c{i}: std.codec.Codec[{ty}] = std.codec.of()
let a{i} = match std.codec.take_with(input, mut at, c{i}) {{
    Ok(take v) => take v,
    Error(e) => return decode_error(e, mut detail),
}}"
        )
        .unwrap();
    }
    generics.push("R: codec".into());
    let generics = generics.join(", ");
    let parameters = parameters.join(", ");
    let arguments = arguments.join(", ");
    let tuple = match types.as_slice() {
        [one] => one.clone(),
        many => format!("({})", many.join(", ")),
    };
    let subject = export.stub_path.join(".");
    let transport = "input: Bytes, max: u64, mut output: Bytes, mut detail: u64";
    writeln!(
        out,
        "
fn invoke_{id}[{generics}](f: fn({parameters}) -> R, {transport}) -> u32 {{
    let mut at = 0u64
    {reads}
    if at != list.len(input) {{
        detail = at
        return 20
    }}
    let value = f({arguments})
    write_result(value, max, mut output, mut detail)
}}
pub fn {entry}({transport}) -> u32 {{
    invoke_{id}(subject.{subject}, input, max, mut output, mut detail)
}}
fn identify_{id}[{generics}](f: fn({parameters}) -> R) -> Inline[u8, 80] {{
    let args: std.codec.Codec[{tuple}] = std.codec.of()
    let result_codec: std.codec.Codec[R] = std.codec.of()
    let mut pair: Inline[u8, 80] =[0; 80]
    codec_identity(args, mut pair, 0)
    codec_identity(result_codec, mut pair, 40)
    pair
}}
pub fn {entry}_identity() -> Inline[u8, 80] {{
    identify_{id}(subject.{subject})
}}"
    )
    .unwrap();
}
