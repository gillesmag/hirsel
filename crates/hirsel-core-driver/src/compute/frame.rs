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
    native: bool,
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
    if native {
        source.push_str(include_str!("native_frame.hirsel"));
        source.push_str("\nfn dispatch(id: u32, input: Bytes, max: u64, mut output: Bytes, mut detail: u64) -> u32 {\n    match id {\n");
        for i in 0..exports.len() {
            writeln!(
                source,
                "        {i} => entry_{i}(input, max, mut output, mut detail),"
            )
            .unwrap();
        }
        source.push_str("        _ => fail(\"invalid native compute export ID\"),\n    }\n}\n");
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
                on_disk: false,
                package_path: None,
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
            stated_loops: false,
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

fn fixed_scalar(schema: &Schema) -> Option<(&'static str, u8)> {
    Some(match schema.root().get(0)?.as_u64()? {
        1 => ("bool", 1),
        2 => ("char", 4),
        3 => ("u8", 1),
        4 => ("u16", 2),
        5 => ("u32", 4),
        6 => ("u64", 8),
        7 => ("i8", 1),
        8 => ("i16", 2),
        9 => ("i32", 4),
        10 => ("i64", 8),
        11 => ("f32", 4),
        12 => ("f64", 8),
        _ => return None,
    })
}

fn adapter(out: &mut String, id: usize, entry: &str, export: &ComputeExport) {
    let mut generics = Vec::new();
    let mut parameters = Vec::new();
    let mut arguments = Vec::new();
    let mut reads = String::new();
    let mut types = Vec::new();
    for (i, (mode, schema)) in export.modes.iter().zip(&export.parameters).enumerate() {
        let prefix = match mode {
            Mode::View => "",
            Mode::Take => "take ",
            Mode::Bytes => "bytes ",
            Mode::Steps => "steps ",
            Mode::Mut => unreachable!("mutable export parameter"),
        };
        let (ty, read) = if let Some((scalar, _)) = fixed_scalar(schema) {
            (
                scalar.to_owned(),
                format!("std.codec.take_{scalar}(input, mut at)"),
            )
        } else {
            generics.push(format!("A{i}: codec"));
            let ty = format!("A{i}");
            writeln!(reads, "let c{i}: std.codec.Codec[{ty}] = std.codec.of()").unwrap();
            (ty, format!("std.codec.take_with(input, mut at, c{i})"))
        };
        types.push(ty.clone());
        parameters.push(format!("{prefix}{ty}"));
        arguments.push(format!("{prefix}a{i}"));
        writeln!(
            reads,
            "let a{i} = match {read} {{
    Ok(take v) => take v,
    Error(e) => return decode_error(e, mut detail),
}}"
        )
        .unwrap();
    }
    let (result, write) = if let Some((scalar, width)) = fixed_scalar(&export.result) {
        // SEM-10 fixes this primitive's width. Its checked leaf writer is
        // sufficient once the exact amount of output has been admitted.
        (
            scalar,
            format!(
                "if {width}u64 > max {{ return 5 }}
    output = list.with_capacity({width})
    std.codec.put_{scalar}(value, mut output)
    0"
            ),
        )
    } else {
        generics.push("R: codec".into());
        (
            "R",
            "write_result(value, max, mut output, mut detail)".into(),
        )
    };
    let generics = if generics.is_empty() {
        String::new()
    } else {
        format!("[{}]", generics.join(", "))
    };
    let parameters = parameters.join(", ");
    let arguments = arguments.join(", ");
    let tuple = match types.as_slice() {
        [one] => one.clone(),
        many => format!("({})", many.join(", ")),
    };
    let path = &export.definition.0;
    let short = hirsel_core_resolve::short_name(&path.package.name);
    // A dependency alias already names the module with the package's short
    // name. The CLI definition and JavaScript path still include that module.
    let skip = usize::from(path.modules.first().is_some_and(|module| module == short));
    let subject = export.stub_path[skip..].join(".");
    let transport = "input: Bytes, max: u64, mut output: Bytes, mut detail: u64";
    writeln!(
        out,
        "
fn invoke_{id}{generics}(f: fn({parameters}) -> {result}, {transport}) -> u32 {{
    let mut at = 0u64
    {reads}
    if at != list.len(input) {{
        detail = at
        return 20
    }}
    let value = f({arguments})
    {write}
}}
pub fn {entry}({transport}) -> u32 {{
    invoke_{id}(subject.{subject}, input, max, mut output, mut detail)
}}
fn identify_{id}{generics}(f: fn({parameters}) -> {result}) -> Inline[u8, 80] {{
    let args: std.codec.Codec[{tuple}] = std.codec.of()
    let result_codec: std.codec.Codec[{result}] = std.codec.of()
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
