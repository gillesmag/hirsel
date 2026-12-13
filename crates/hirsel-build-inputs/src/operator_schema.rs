use hirsel_core_syntax::{NodeId, NodeKind, ParseMode, Symbols, SyntaxFile, parse};
use std::{fmt::Write, fs, path::Path};

const OPERATOR_TYPES: &[(&str, ParseMode, &[&str])] = &[
    (
        "core/programs/platform/operator.hirsel",
        ParseMode::Source,
        &[],
    ),
    (
        "core/programs/platform/operator-cut-pin.hirsel",
        ParseMode::Source,
        &[],
    ),
    (
        "core/core/places.hirsel",
        ParseMode::Signatures,
        &["CutBoundary", "CutId"],
    ),
    (
        "core/programs/store/restore-plan.hirsel",
        ParseMode::Source,
        &["RestoreToken", "RestorePoint"],
    ),
    (
        "core/programs/store/restore-cut-output.hirsel",
        ParseMode::Source,
        &["CutOutput", "GenesisObservation"],
    ),
    (
        "core/programs/store/store-page-inventory.hirsel",
        ParseMode::Source,
        &["HistoryRef"],
    ),
];
const EDGE_POLICY: &str = "core/programs/runner/edge-policy-schema.hirsel";

pub fn generate(repository: &Path) -> String {
    let source = |file: &str| {
        let path = repository.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read operator schema {}: {error}", path.display()))
    };
    let mut out = String::new();
    for &(file, mode, names) in OPERATOR_TYPES {
        generate_types(&mut out, file, &source(file), mode, names);
    }
    generate_external_wire(
        &mut out,
        EDGE_POLICY,
        &source(EDGE_POLICY),
        "hirsel_config_schema::pkg_v1",
    );
    out
}

fn generate_types(out: &mut String, label: &str, source: &str, mode: ParseMode, names: &[&str]) {
    let parsed = parse(source, mode, &mut Symbols::default());
    assert!(
        parsed.diagnostics.is_empty() && parsed.resource_refusal.is_none(),
        "cannot parse {label} schema: {:?}",
        parsed.diagnostics
    );
    let file = &parsed.syntax;
    for item in file.items() {
        if file.tree.node(item.root).kind != NodeKind::TypeDecl {
            continue;
        }
        let schema = Schema {
            file,
            offset: item.file_offset as usize,
        };
        let children = file.tree.children(item.root);
        if !schema.has_codec_bound(children) {
            continue;
        }
        let name = schema.name(item.root);
        if !names.is_empty() && !names.contains(&name) {
            continue;
        }
        for &node in children {
            match schema.kind(node) {
                NodeKind::Fields => schema.record(out, name, node),
                NodeKind::Variants => schema.sum(out, name, node),
                NodeKind::Generics | NodeKind::CodecVia => {
                    panic!("unsupported operator codec declaration {name}");
                }
                _ => {}
            }
        }
    }
}

fn generate_external_wire(out: &mut String, label: &str, source: &str, module_path: &str) {
    let parsed = parse(source, ParseMode::Source, &mut Symbols::default());
    assert!(
        parsed.diagnostics.is_empty() && parsed.resource_refusal.is_none(),
        "cannot parse {label}: {:?}",
        parsed.diagnostics
    );
    let file = &parsed.syntax;
    for item in file.items() {
        if file.tree.node(item.root).kind != NodeKind::TypeDecl {
            continue;
        }
        let schema = Schema {
            file,
            offset: item.file_offset as usize,
        };
        let children = file.tree.children(item.root);
        if !schema.has_codec_bound(children) {
            continue;
        }
        let name = schema.name(item.root);
        let target = format!("{module_path}::{name}");
        for &node in children {
            match schema.kind(node) {
                NodeKind::Fields => schema.external_record(out, name, &target, node),
                NodeKind::Variants => schema.external_sum(out, name, &target, node),
                NodeKind::Generics | NodeKind::CodecVia => {
                    panic!("unsupported {label} codec declaration {name}");
                }
                _ => {}
            }
        }
    }
}

struct Schema<'a> {
    file: &'a SyntaxFile,
    offset: usize,
}

impl<'a> Schema<'a> {
    fn kind(&self, node: NodeId) -> NodeKind {
        self.file.tree.node(node).kind
    }

    fn name(&self, node: NodeId) -> &'a str {
        let token = self.file.tree.node(node).token.expect("schema name");
        self.file.tree.token_text(&self.file.source, token)
    }

    fn has_codec_bound(&self, children: &[NodeId]) -> bool {
        children.iter().any(|&n| {
            self.kind(n) == NodeKind::Bounds
                && self
                    .file
                    .tree
                    .children(n)
                    .iter()
                    .any(|&b| self.name(b) == "codec")
        })
    }

    fn ty(&self, node: NodeId) -> String {
        let children = self.file.tree.children(node);
        match self.kind(node) {
            NodeKind::GroupType => self.ty(children[0]),
            NodeKind::TupleType => {
                let parts: Vec<_> = children.iter().map(|&part| self.ty(part)).collect();
                format!("({})", parts.join(", "))
            }
            NodeKind::TypeArguments => {
                if let [head, element, length] = children
                    && self.name(*head) == "Inline"
                    && self.name(*element) == "u8"
                    && self.kind(*length) == NodeKind::Literal
                {
                    let n: usize = self.name(*length).parse().expect("inline byte count");
                    return format!("InlineBytes<{n}>");
                }
                let [head, argument] = children else {
                    panic!("expected one type argument in operator schema");
                };
                let container = match self.ty(*head).as_str() {
                    "List" => "Vec",
                    "Option" => "Option",
                    other => panic!("unsupported operator container {other}"),
                };
                format!("{container}<{}>", self.ty(*argument))
            }
            NodeKind::TypePath => {
                let span = self.file.tree.node(node).origin.span;
                let text = &self.file.source
                    [self.offset + span.start as usize..self.offset + span.end as usize];
                match text {
                    "StoreId" | "store.StoreId" => "CatalogStore".into(),
                    "Claim" | "store.Claim" => "StoreClaim".into(),
                    "store.RestorePoint" => "RestorePoint".into(),
                    "store.CutOutput" => "CutOutput".into(),
                    "store.GenesisObservation" => "GenesisObservation".into(),
                    "pages.HistoryRef" => "HistoryRef".into(),
                    "places.CutBoundary" => "CutBoundary".into(),
                    "places.CutId" => "CutId".into(),
                    "Bytes" => "Vec<u8>".into(),
                    "launcher.Attempt" => "Attempt".into(),
                    "launcher.Group" => "Group".into(),
                    "launcher.Status" => "crate::launcher::session::Status".into(),
                    "launcher.Grants" => "Grants".into(),
                    "launch_grant.GrantKind" => "hirsel_core_ids::launch::GrantKind".into(),
                    "launcher.Binding" => {
                        "hirsel_core_driver::native::recipe_grants::EntryBinding".into()
                    }
                    "launcher.Wanted" => "Needed".into(),
                    "places.Fates" => "Fates".into(),
                    "runner.EdgePolicy" => "hirsel_config_schema::pkg_v1::EdgePolicy".into(),
                    "runner.TriggerReport" => "TriggerReport".into(),
                    "runner.AwakeWhy" => "crate::launcher::session::AwakeWhy".into(),
                    "runner.ResolvedRoom" => "crate::launcher::session::ResolvedRoom".into(),
                    other => other.into(),
                }
            }
            other => panic!("unsupported operator field type {other:?}"),
        }
    }

    fn record(&self, out: &mut String, name: &str, node: NodeId) {
        let fields: Vec<_> = self
            .file
            .tree
            .children(node)
            .iter()
            .map(|&field| {
                let [ty] = self.file.tree.children(field) else {
                    panic!("expected a field without a default in {name}");
                };
                assert_eq!(self.kind(field), NodeKind::Field, "{name}");
                let field = self.name(field);
                let ty = self.ty(*ty);
                let ty = match (name, field, ty.as_str()) {
                    ("Registration", "packages", "Vec<Vec<u8>>") => "Vec<[u8; 32]>".into(),
                    _ => ty,
                };
                (field, ty)
            })
            .collect();
        let default = match name {
            "Preview" => ", Default",
            "EventPosition" => ", Copy",
            _ => "",
        };
        writeln!(out, "#[derive(Clone, Debug{default}, PartialEq, Eq)]").unwrap();
        writeln!(out, "pub struct {name} {{").unwrap();
        for (field, ty) in &fields {
            writeln!(out, "    pub {field}: {ty},").unwrap();
        }
        writeln!(out, "}}").unwrap();
        let field_names: Vec<_> = fields.iter().map(|(field, _)| *field).collect();
        write_record_wire(out, name, &field_names);
    }

    fn external_record(&self, out: &mut String, name: &str, target: &str, node: NodeId) {
        let fields: Vec<_> = self
            .file
            .tree
            .children(node)
            .iter()
            .copied()
            .filter(|&field| self.kind(field) != NodeKind::Was)
            .map(|field| {
                assert_eq!(self.kind(field), NodeKind::Field, "{name}");
                assert!(
                    !self.file.tree.children(field).is_empty(),
                    "expected a field type in {name}"
                );
                self.name(field)
            })
            .collect();
        write_record_wire(out, target, &fields);
    }

    fn external_sum(&self, out: &mut String, name: &str, target: &str, node: NodeId) {
        enum ExternalVariant<'a> {
            Unit(&'a str),
            Positional(&'a str, usize),
            Labelled(&'a str, Vec<&'a str>),
        }
        let variants: Vec<_> = self
            .file
            .tree
            .children(node)
            .iter()
            .map(|&variant| {
                assert_eq!(self.kind(variant), NodeKind::Variant, "{name}");
                let variant_name = self.name(variant);
                let payloads: Vec<_> = self
                    .file
                    .tree
                    .children(variant)
                    .iter()
                    .copied()
                    .filter(|&child| self.kind(child) == NodeKind::Payload)
                    .collect();
                if payloads.is_empty() {
                    ExternalVariant::Unit(variant_name)
                } else if self.file.tree.node(payloads[0]).token.is_some() {
                    let fields = payloads.into_iter().map(|f| self.name(f)).collect();
                    ExternalVariant::Labelled(variant_name, fields)
                } else {
                    ExternalVariant::Positional(variant_name, payloads.len())
                }
            })
            .collect();
        writeln!(out, "impl Wire for {target} {{").unwrap();
        writeln!(
            out,
            "    fn put(&self, w: &mut Writer) {{\n        match self {{"
        )
        .unwrap();
        for (tag, variant) in variants.iter().enumerate() {
            match variant {
                ExternalVariant::Unit(variant_name) => {
                    writeln!(
                        out,
                        "            Self::{variant_name} => {{\n                w.u32({tag});\n            }}"
                    )
                    .unwrap();
                }
                ExternalVariant::Positional(variant_name, count) => {
                    let bindings: Vec<_> = (0..*count).map(|i| format!("x{i}")).collect();
                    writeln!(
                        out,
                        "            Self::{variant_name}({}) => {{\n                w.u32({tag});",
                        bindings.join(", ")
                    )
                    .unwrap();
                    for binding in &bindings {
                        writeln!(out, "                {binding}.put(w);").unwrap();
                    }
                    writeln!(out, "            }}").unwrap();
                }
                ExternalVariant::Labelled(variant_name, fields) => {
                    writeln!(
                        out,
                        "            Self::{variant_name} {{ {} }} => {{\n                w.u32({tag});",
                        fields.join(", ")
                    )
                    .unwrap();
                    for field in fields {
                        writeln!(out, "                {field}.put(w);").unwrap();
                    }
                    writeln!(out, "            }}").unwrap();
                }
            }
        }
        writeln!(
            out,
            "        }}\n    }}\n    fn get(r: &mut Reader<'_>) -> io::Result<Self> {{"
        )
        .unwrap();
        writeln!(out, "        Ok(match r.u32()? {{").unwrap();
        for (tag, variant) in variants.iter().enumerate() {
            match variant {
                ExternalVariant::Unit(variant_name) => {
                    writeln!(out, "            {tag} => Self::{variant_name},").unwrap();
                }
                ExternalVariant::Positional(variant_name, count) => {
                    let reads = vec!["Wire::get(r)?"; *count].join(", ");
                    writeln!(out, "            {tag} => Self::{variant_name}({reads}),").unwrap();
                }
                ExternalVariant::Labelled(variant_name, fields) => {
                    let reads = fields
                        .iter()
                        .map(|field| format!("{field}: Wire::get(r)?"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    writeln!(
                        out,
                        "            {tag} => Self::{variant_name} {{ {reads} }},"
                    )
                    .unwrap();
                }
            }
        }
        let error = match name {
            "Exposure" => "invalid route exposure".into(),
            _ => format!("edge policy {} tag", name.to_ascii_lowercase()),
        };
        writeln!(out, "            _ => return Err(malformed({error:?})),").unwrap();
        writeln!(out, "        }})\n    }}\n}}").unwrap();
    }

    fn sum(&self, out: &mut String, name: &str, node: NodeId) {
        let variants: Vec<_> = self
            .file
            .tree
            .children(node)
            .iter()
            .map(|&variant| {
                assert_eq!(self.kind(variant), NodeKind::Variant, "{name}");
                let written = self.name(variant);
                let variant_name = rust_variant(name, written);
                let fields = self
                    .file
                    .tree
                    .children(variant)
                    .iter()
                    .map(|&payload| {
                        let [ty] = self.file.tree.children(payload) else {
                            panic!("expected a payload type in {name}.{written}");
                        };
                        let ty = self.ty(*ty);
                        match (name, written, ty.as_str()) {
                            ("Code", "Pinned", "Vec<u8>") => "[u8; 32]".into(),
                            ("Code", "Published", "Vec<Vec<u8>>") => "Vec<[u8; 32]>".into(),
                            ("Ask", "BeginAsk" | "RegisterAsk", "Registration")
                            | ("Ask", "DecideAsk", "Decision")
                            | ("Phase", "AwaitDecision", "Decision")
                            | ("StackRollbackAction", "RollbackRelease", "Registration") => {
                                format!("Box<{ty}>")
                            }
                            _ => ty,
                        }
                    })
                    .collect::<Vec<_>>();
                (variant_name, fields)
            })
            .collect();
        let copy = if matches!(
            name,
            "EntryChange" | "Class" | "DecisionStage" | "Disposal" | "Health" | "OperationPhase"
        ) {
            ", Copy"
        } else {
            ""
        };
        writeln!(out, "#[derive(Clone{copy}, Debug, PartialEq, Eq)]").unwrap();
        writeln!(out, "pub enum {name} {{").unwrap();
        for (variant, fields) in &variants {
            writeln!(out, "    {},", constructor(name, variant, fields)).unwrap();
        }
        writeln!(out, "}}\nimpl Wire for {name} {{").unwrap();
        writeln!(
            out,
            "    fn put(&self, w: &mut Writer) {{\n        match self {{"
        )
        .unwrap();
        for (tag, (variant, fields)) in variants.iter().enumerate() {
            let bindings: Vec<_> = (0..fields.len()).map(|i| format!("x{i}")).collect();
            let pattern = constructor(name, variant, &bindings);
            writeln!(
                out,
                "            Self::{pattern} => {{\n                w.u32({tag});"
            )
            .unwrap();
            for binding in &bindings {
                writeln!(out, "                {binding}.put(w);").unwrap();
            }
            writeln!(out, "            }}").unwrap();
        }
        writeln!(
            out,
            "        }}\n    }}\n    fn get(r: &mut Reader<'_>) -> io::Result<Self> {{"
        )
        .unwrap();
        writeln!(out, "        Ok(match r.u32()? {{").unwrap();
        for (tag, (variant, fields)) in variants.iter().enumerate() {
            let reads = vec!["Wire::get(r)?".to_owned(); fields.len()];
            let value = constructor(name, variant, &reads);
            writeln!(out, "            {tag} => Self::{value},").unwrap();
        }
        let error = match name {
            "Forward" => "front forwarding mode".into(),
            "Resolved" => "operator pin tag".into(),
            "EntryChange" => "entry change tag".into(),
            "DecisionStage" => "decision stage tag".into(),
            "BeginInput" => "operator begin input tag".into(),
            _ => format!("operator {} tag", name.to_ascii_lowercase()),
        };
        writeln!(out, "            _ => return Err(malformed({error:?})),").unwrap();
        writeln!(out, "        }})\n    }}\n}}").unwrap();
    }
}

fn write_record_wire(out: &mut String, target: &str, fields: &[&str]) {
    writeln!(out, "impl Wire for {target} {{").unwrap();
    writeln!(out, "    fn put(&self, w: &mut Writer) {{").unwrap();
    for field in fields {
        writeln!(out, "        self.{field}.put(w);").unwrap();
    }
    writeln!(
        out,
        "    }}\n    fn get(r: &mut Reader<'_>) -> io::Result<Self> {{"
    )
    .unwrap();
    writeln!(out, "        Ok(Self {{").unwrap();
    for field in fields {
        writeln!(out, "            {field}: Wire::get(r)?,").unwrap();
    }
    writeln!(out, "        }})\n    }}\n}}").unwrap();
}

fn rust_variant<'a>(ty: &str, written: &'a str) -> &'a str {
    if (ty, written) == ("Class", "NotInstalledClass") {
        return "NotInstalledAfterRecovery";
    }
    if ty == "EntryChange" {
        return written.strip_prefix("Entry").unwrap_or(written);
    }
    let suffix = match ty {
        "Input" => "Input",
        "BeginInput" => "Begin",
        "DecisionStage" => "Stage",
        "OwedCause" => "Cause",
        other => other,
    };
    written.strip_suffix(suffix).unwrap_or(written)
}

fn constructor(ty: &str, variant: &str, fields: &[String]) -> String {
    if (ty, variant) == ("BeginInput", "Source") {
        let [manifest, gate] = fields else {
            panic!("expected a manifest and gate in SourceBegin");
        };
        // Preserve the named fields in the CLI's existing representation.
        format!("{variant} {{ manifest: {manifest}, gate: {gate} }}")
    } else if (ty, variant) == ("Answer", "AlreadyAt") {
        let [recipe, desired_digest] = fields else {
            panic!("expected a recipe and desired_digest in AlreadyAtAnswer");
        };
        format!("{variant} {{ recipe: {recipe}, desired_digest: {desired_digest} }}")
    } else if fields.is_empty() {
        variant.into()
    } else {
        format!("{variant}({})", fields.join(", "))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn generates_external_edge_policy_wire_and_skips_non_codec_types() {
        let edge_policy = r#"
pub type EdgePeer: codec + shareable + send {
    cidrs: List[String],
    header: String,
}
pub type Exposure: key + codec + shareable + send = Public | Private
pub opaque type CompiledEdgePolicy: shareable + send {
    prefix: Option[String],
}
"#;
        let mut out = String::new();
        super::generate_external_wire(
            &mut out,
            super::EDGE_POLICY,
            edge_policy,
            "hirsel_config_schema::pkg_v1",
        );
        assert!(out.contains("impl Wire for hirsel_config_schema::pkg_v1::EdgePeer {"));
        assert!(out.contains("self.cidrs.put(w);\n        self.header.put(w);"));
        assert!(out.contains("impl Wire for hirsel_config_schema::pkg_v1::Exposure {"));
        assert!(out.contains("0 => Self::Public,"));
        assert!(out.contains("1 => Self::Private,"));
        assert!(!out.contains("struct EdgePeer"));
        assert!(!out.contains("enum Exposure"));
        assert!(!out.contains("CompiledEdgePolicy"));
    }
}
