use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum BinderKind {
    Local,
    Parameter,
    TypeParameter,
    Region,
    Label,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Binder {
    pub id: u32,
    pub name: Symbol,
    pub kind: BinderKind,
    pub site: Site,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Target {
    Definition(DefinitionId),
    Module(ModuleId),
    Binder(u32),
    Builtin(Symbol),
    ContextualConstructor {
        name: Symbol,
        module: Option<ModuleId>,
    },
    Missing,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub enum LookupScope {
    Local(u32),
    Bind(u32),
    Label(u32),
    Module(ModuleId),
    Prelude(PackageKey),
    Modules(PackageKey),
    Children(ModuleId),
    Variants(ModuleId),
    QualifiedVariants(ModuleId),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LookupResult {
    Found(Target),
    Missing,
    Private(DefinitionId),
    Opaque(DefinitionId),
    Shadowed(Target),
    Ambiguous,
}
/// One dependency fact per distinct scope/name/namespace/mode in this item.
/// The first site is retained; a use's field suffix stays on the original token tape.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Lookup {
    pub node: NodeId,
    pub scope: LookupScope,
    pub symbol: Symbol,
    pub namespace: Namespace,
    pub constructor: bool,
    pub result: LookupResult,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResolvedUse {
    pub node: NodeId,
    pub target: Target,
    pub projections: Span,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Resolution {
    pub names: Vec<ResolvedUse>,
    pub binders: Vec<Binder>,
    pub reads: Vec<Lookup>,
    pub diagnostics: Vec<Refusal>,
    /// The node whose nesting reaches [`RESOLVE_NESTING_LIMIT`], and that limit.
    pub resource_refusal: Option<(Site, u32)>,
}
