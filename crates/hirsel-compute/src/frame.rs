//! Build the invocation adapters as ordinary checked Hirsel. The function item
//! infers the closed argument and result types, including private nominal types.
use crate::{ComputeExport, Role};
use hirsel_core_front::Mode;
use hirsel_core_ids::{ContentHash, DefPath, PackageId};
use hirsel_core_ir::Identity;
use hirsel_core_resolve::{
    CapturedSource, CorpusManifest, ModuleSource, PackageManifest, PackageNamespace,
};
use hirsel_sdk::Schema;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub fn install(
    inputs: &mut CorpusManifest,
    subject: &PackageId,
    exports: &[ComputeExport],
    state: Option<&DefPath>,
    native: bool,
    packet_fixture: bool,
) -> BTreeMap<DefPath, Identity> {
    let mut package = PackageId::v1("hirsel.compute/frames");
    while inputs.packages.iter().any(|p| p.package == package) {
        package.name.push('_');
    }
    let mut source = include_str!("frame.hirsel").to_owned();
    let mut entries = BTreeMap::new();
    let state = state.map(spelled);
    for (i, export) in exports.iter().enumerate() {
        let entry = format!("entry_{i}");
        adapter(
            &mut source,
            i,
            &entry,
            export,
            state.as_deref(),
            packet_fixture,
        );
        let mut path = export.definition.clone();
        path.item_mut().package = package.clone();
        path.item_mut().modules = vec!["frame".into()];
        path.item_mut().name = entry;
        entries.insert(export.definition.clone(), Identity::plain(path));
    }
    if native {
        runner(&mut source, exports, state.as_deref());
    }
    let std = PackageId::v1("std");
    inputs.packages.push(PackageManifest {
        package,
        sources: vec![ModuleSource {
            package_path: None,
            modules: vec!["frame".into()],
            file: "frame.hirsel".into(),
            foreign: None,
            signatures: false,
            captured: Some(CapturedSource {
                bytes: source.into_bytes().into(),
                name: Some("frame.hirsel".into()),
                on_disk: false,
                test: false,
            }),
        }],
        dependencies: [PackageId::v1("core"), std.clone(), subject.clone()]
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
            test_aliases: Default::default(),
            aliases: [("subject".into(), subject.clone()), ("std".into(), std)].into(),
        }),
        toolchain: false,
    });
    entries
}

pub fn metadata(entry: &Identity) -> Identity {
    let mut id = entry.clone();
    id.definition.item_mut().name.push_str("_identity");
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

/// How the frame package spells a definition of the subject package.
fn spelled(path: &DefPath) -> String {
    let path = &path.0;
    let short = hirsel_core_resolve::short_name(&path.package.name);
    // A dependency alias already names the module with the package's short
    // name. The CLI definition and JavaScript path still include that module.
    let skip = usize::from(path.modules.first().is_some_and(|module| module == short));
    path.modules[skip..]
        .iter()
        .chain([&path.name])
        .fold("subject".to_owned(), |name, part| name + "." + part)
}

/// The adapter of one export. `invoke` decodes, calls and encodes. A step
/// lends it the state and a view shows it: the raw entry takes them from the
/// instance's state slot, a list of at most one state, and the native runner
/// from its own owner. An open's raw entry fills the slot.
fn adapter(
    out: &mut String,
    id: usize,
    entry: &str,
    export: &ComputeExport,
    state: Option<&str>,
    packet_fixture: bool,
) {
    let mut generics = Vec::new();
    let mut parameters = Vec::new();
    let mut arguments = Vec::new();
    let mut reads = String::new();
    let mut types = Vec::new();
    let state = state.unwrap_or_default();
    let transport = "input: Bytes, max: u64, mut output: Bytes, mut detail: u64";
    // What `invoke` takes after the transport, what the raw entry takes, and
    // what the raw entry passes on.
    let (held, slot, lend) = match export.role {
        Role::Call => (String::new(), String::new(), ""),
        Role::Open => (
            format!(", mut state: List[{state}]"),
            format!(", mut state: List[{state}]"),
            ", mut state",
        ),
        Role::Step => {
            parameters.push(format!("mut {state}"));
            arguments.push("mut state".to_owned());
            (
                format!(", mut state: {state}"),
                format!(", mut state: List[{state}]"),
                ", mut state[0]",
            )
        }
        Role::View => {
            parameters.push(state.to_owned());
            arguments.push("state".to_owned());
            (
                format!(", state: {state}"),
                format!(", state: List[{state}]"),
                ", state[0]",
            )
        }
    };
    let (grants, take_grants) = if packet_fixture && export.role == Role::Open {
        parameters.extend(["take Secret".into(), "take Secret".into()]);
        arguments.extend(["take send".into(), "take receive".into()]);
        (
            ", take send: Secret, take receive: Secret",
            ", take send, take receive",
        )
    } else {
        ("", "")
    };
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
    let fallible = export.role == Role::Open && export.result.root().get(0) != Some(&0.into());
    // The type `f` returns, the type whose bytes cross back, and the encoding.
    let (result, crossing, write) = if export.role == Role::Open {
        let keep = "state = list.with_capacity(1)
            list.push(mut state, take made)";
        if fallible {
            generics.push("E: codec".into());
            (
                format!("Result[{state}, E]"),
                "Result[(), E]".to_owned(),
                format!(
                    "match take value {{
        Ok(take made) => {{
            let reply: Result[(), E] = Ok(())
            let code = write_result(reply, max, mut output, mut detail)
            if code == 0 {{
            {keep}
            }}
            code
        }},
        Error(take e) => {{
            let reply: Result[(), E] = Error(take e)
            write_result(reply, max, mut output, mut detail)
        }},
    }}"
                ),
            )
        } else {
            (
                state.to_owned(),
                "()".to_owned(),
                format!(
                    "let made = take value
            {keep}
    0"
                ),
            )
        }
    } else if let Some((scalar, width)) = fixed_scalar(&export.result) {
        // SEM-10 fixes this primitive's width. Its checked leaf writer is
        // sufficient once the exact amount of output has been admitted.
        (
            scalar.to_owned(),
            scalar.to_owned(),
            format!(
                "if {width}u64 > max {{ return 5 }}
    output = list.with_capacity({width})
    std.codec.put_{scalar}(mut output, value)
    0"
            ),
        )
    } else {
        generics.push("R: codec".into());
        (
            "R".to_owned(),
            "R".to_owned(),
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
    let subject = spelled(&export.definition);
    writeln!(
        out,
        "
fn invoke_{id}{generics}(f: fn({parameters}) -> {result}, {transport}{held}{grants}) -> u32 {{
    let mut at = 0u64
    {reads}
    if at != list.len(input) {{
        detail = at
        return 20
    }}
    let value = f({arguments})
    {write}
}}
pub fn {entry}({transport}{slot}{grants}) -> u32 {{
    invoke_{id}({subject}, input, max, mut output, mut detail{lend}{take_grants})
}}
fn identify_{id}{generics}(f: fn({parameters}) -> {result}) -> Inline[u8, 80] {{
    let args: std.codec.Codec[{tuple}] = std.codec.of()
    let result_codec: std.codec.Codec[{crossing}] = std.codec.of()
    let mut pair: Inline[u8, 80] =[0; 80]
    codec_identity(args, mut pair, 0)
    codec_identity(result_codec, mut pair, 40)
    pair
}}
pub fn {entry}_identity() -> Inline[u8, 80] {{
    identify_{id}({subject})
}}"
    )
    .unwrap();
}

/// The native twin of the instance: `main` runs one trace of frames against
/// one state, which it owns for the whole trace.
fn runner(out: &mut String, exports: &[ComputeExport], state: Option<&str>) {
    let transport = "id: u32, input: Bytes, max: u64, mut output: Bytes, mut detail: u64";
    let stop = "        _ => fail(\"invalid native compute export ID\"),\n    }\n}\n";
    let pass = "input, max, mut output, mut detail";
    out.push_str("\nfn role(id: u32) -> u32 {\n    match id {\n");
    for (i, export) in exports.iter().enumerate() {
        writeln!(out, "        {i} => {},", export.role as u8).unwrap();
    }
    out.push_str(stop);
    let Some(state) = state else {
        writeln!(out, "fn rest({transport}) -> u32 {{\n    match id {{").unwrap();
        for i in 0..exports.len() {
            writeln!(out, "        {i} => entry_{i}({pass}),").unwrap();
        }
        out.push_str(stop);
        out.push_str(include_str!("native_frame.hirsel"));
        out.push_str(include_str!("native_calls.hirsel"));
        return;
    };
    writeln!(
        out,
        "fn rest({transport}, state: Option[{state}]) -> u32 {{\n    match id {{"
    )
    .unwrap();
    for (i, export) in exports.iter().enumerate() {
        match export.role {
            Role::Call => writeln!(out, "        {i} => entry_{i}({pass}),"),
            Role::View => writeln!(
                out,
                "        {i} => match state {{
            Some(held) => invoke_{i}({}, {pass}, held),
            None => fail(\"view of no state\"),
        }},",
                spelled(&export.definition)
            ),
            Role::Open | Role::Step => Ok(()),
        }
        .unwrap();
    }
    out.push_str(stop);
    writeln!(
        out,
        "fn open({transport}, mut state: List[{state}]) -> u32 {{\n    match id {{"
    )
    .unwrap();
    for (i, export) in exports.iter().enumerate() {
        if export.role == Role::Open {
            writeln!(out, "        {i} => entry_{i}({pass}, mut state),").unwrap();
        }
    }
    out.push_str(stop);
    writeln!(
        out,
        "fn step({transport}, mut state: {state}) -> u32 {{\n    match id {{"
    )
    .unwrap();
    for (i, export) in exports.iter().enumerate() {
        if export.role == Role::Step {
            writeln!(
                out,
                "        {i} => invoke_{i}({}, {pass}, mut state),",
                spelled(&export.definition)
            )
            .unwrap();
        }
    }
    out.push_str(stop);
    out.push_str(include_str!("native_frame.hirsel"));
    out.push_str(&include_str!("native_machine.hirsel").replace("STATE", state));
}
