//! Foreign declarations (FFI-2, FFI-4 to FFI-7), before body checking or archive admission.
use crate::decls::is_core_prelude;
use crate::{
    DeclBody, DeclId, Def, ERROR, FnDecl, H_RAW_HANDLE, Mode, ParamDecl, Program, Repr, Role, Rows,
    TyId, TyKind, TyRead, TypeDecl, refusal,
};
use hirsel_core_ids::{DefPath, ForeignThread};
use hirsel_core_layout::Scalar;
use hirsel_core_resolve::{Containment, ModuleId, Refusal, Site, Target};
use hirsel_core_syntax::{NodeId, NodeKind};
use std::collections::{BTreeMap, BTreeSet};

pub enum AbiParameter {
    Scalar(Scalar),
    List { element: Scalar, mutable: bool },
    Handle { kind: DefPath, release: bool },
    Dir,
}

pub enum AbiResult {
    Unit,
    Scalar(Scalar),
    New(DefPath),
}

pub struct AbiSignature {
    pub name: String,
    pub waits: bool,
    pub params: Vec<(String, AbiParameter)>,
    pub result: AbiResult,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Marker {
    Interface,
    Handle,
}

impl Marker {
    pub(crate) fn of(decl: &TypeDecl) -> Option<Self> {
        if decl.role == Some(Role::ForeignHandle) {
            Some(Self::Handle)
        } else if is_core_prelude(&decl.path, &["Foreign"]) {
            Some(Self::Interface)
        } else {
            None
        }
    }

    pub(crate) fn rule(self) -> &'static str {
        match self {
            Self::Interface => "FFI-4",
            Self::Handle => "FFI-6",
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Interface => "Foreign takes a foreign interface",
            Self::Handle => "foreign.Ptr takes a handle kind of this package",
        }
    }

    fn argument(self, p: &Program<'_>, ty: TyId) -> Option<TyId> {
        let TyKind::Adt(d, args) = p.types.kind(ty) else {
            return None;
        };
        let [argument] = args.as_slice() else {
            return None;
        };
        (Marker::of(&p.decls[d.index()])? == self).then_some(*argument)
    }
}

#[derive(Default)]
pub(crate) struct Names {
    interfaces: BTreeMap<DeclId, Site>,
    kinds: BTreeMap<DeclId, Site>,
    /// Handle kinds of contained modules, whose `foreign.Ptr` is not send (FFI-12).
    contained: BTreeSet<DeclId>,
}

#[derive(Default)]
pub(crate) struct CheckedHeaders {
    names: Names,
    calls: BTreeMap<usize, CallShape>,
}

struct CallShape {
    params: Vec<AbiType>,
    result: AbiType,
    release: Option<usize>,
}

#[derive(Clone, Copy)]
enum AbiType {
    Unit,
    Scalar(Scalar),
    List { element: Scalar, mutable: bool },
    Dir,
    Handle { kind: TyId, release: bool },
    New(TyId),
    Other,
}

impl AbiType {
    fn scalar_or_unit(self) -> bool {
        matches!(self, Self::Unit | Self::Scalar(_))
    }
}

fn ffi_scalar(kind: &TyKind) -> Option<Scalar> {
    match kind {
        TyKind::Scalar(s) if !matches!(s, Scalar::Bool | Scalar::Char) => Some(*s),
        _ => None,
    }
}

impl Names {
    pub(crate) fn admits(
        &self,
        p: &Program<'_>,
        types: &impl TyRead,
        marker: Marker,
        ty: TyId,
        module: ModuleId,
    ) -> bool {
        let TyKind::Adt(d, _) = types.kind(ty) else {
            return false;
        };
        match marker {
            Marker::Interface => self.interfaces.contains_key(d),
            Marker::Handle => {
                self.kinds.contains_key(d)
                    && p.index.module_package(module)
                        == p.index.module_package(p.decls[d.index()].site.module)
            }
        }
    }
}

struct KindUse {
    first_use: Site,
    made: bool,
    releases: u32,
}

impl Program<'_> {
    /// A successful make gives the run a release obligation, including when
    /// retained source never calls that release explicitly.
    pub(crate) fn foreign_release_for(&self, make: usize) -> Option<usize> {
        if !self.index.module_is_foreign(self.fns[make].site.module) {
            return None;
        }
        self.checked_foreign_headers().calls.get(&make)?.release
    }

    pub fn foreign_function_header(&self, function: &FnDecl) -> Option<(DefPath, String)> {
        if !self.index.module_is_foreign(function.site.module) {
            return None;
        }
        let interface = Marker::Interface.argument(self, function.params.first()?.ty)?;
        let TyKind::Adt(declaration, _) = self.types.kind(interface) else {
            return None;
        };
        let encoded = crate::identity::code_identity(&self.decls, &self.types, function, &[])?;
        let start = 1 + function.path.definition_identity().len();
        let header = String::from_utf8(encoded[start..].to_vec()).ok()?;
        Some((self.decls[declaration.index()].path.clone(), header))
    }

    /// The C ABI of a module whose declarations have passed FFI-2 and FFI-4 to FFI-7.
    pub fn foreign_abi(&self, module: ModuleId) -> Option<Vec<AbiSignature>> {
        if !self.index.module_is_foreign(module) || !self.refusals.is_empty() {
            return None;
        }
        let kind_name = |ty| {
            let TyKind::Adt(d, _) = self.types.kind(ty) else {
                unreachable!("a checked handle kind is a nominal type");
            };
            self.decls[d.index()].path.clone()
        };
        Some(
            self.checked_foreign_headers()
                .calls
                .iter()
                .filter_map(|(&function, shape)| {
                    let fd = &self.fns[function];
                    if fd.site.module != module {
                        return None;
                    }
                    let params = fd.params[1..]
                        .iter()
                        .zip(&shape.params)
                        .map(|(p, shape)| {
                            let abi = match *shape {
                                AbiType::Scalar(scalar) => AbiParameter::Scalar(scalar),
                                AbiType::List { element, mutable } => {
                                    AbiParameter::List { element, mutable }
                                }
                                AbiType::Dir => AbiParameter::Dir,
                                AbiType::Handle { kind, release } => AbiParameter::Handle {
                                    kind: kind_name(kind),
                                    release,
                                },
                                _ => unreachable!("a checked foreign parameter has an ABI form"),
                            };
                            (self.index.symbols.text(p.name).to_owned(), abi)
                        })
                        .collect();
                    let result = match shape.result {
                        AbiType::New(kind) => AbiResult::New(kind_name(kind)),
                        AbiType::Scalar(scalar) => AbiResult::Scalar(scalar),
                        _ => AbiResult::Unit,
                    };
                    Some(AbiSignature {
                        name: fd.path.0.name.clone(),
                        waits: fd.waits,
                        params,
                        result,
                    })
                })
                .collect(),
        )
    }

    pub(crate) fn check_foreign_signatures(&mut self) {
        let (headers, refusals) = self.foreign_headers();
        self.foreign_headers.get_or_init(|| headers);
        self.refusals.extend(refusals);
    }

    pub(crate) fn foreign_names(&self) -> &Names {
        &self.checked_foreign_headers().names
    }

    fn checked_foreign_headers(&self) -> &CheckedHeaders {
        // The declaration layer stores the source rows. Derive these facts
        // on first use after restoring an accepted layer.
        self.foreign_headers
            .get_or_init(|| self.foreign_headers().0)
    }

    fn foreign_headers(&self) -> (CheckedHeaders, Vec<Refusal>) {
        let mut headers = CheckedHeaders::default();
        let names = &mut headers.names;
        let mut refusals = Vec::new();
        if !self.index.has_foreign_modules() {
            return (headers, refusals);
        }
        let mut interfaces = BTreeMap::new();
        let mut uses = BTreeMap::<(ModuleId, DeclId), KindUse>::new();
        let mut releases = BTreeMap::new();
        let local_start = self.fns.base_len();
        for (function, fd) in self.fns.iter().enumerate() {
            let module = fd.site.module;
            let Some(containment) = self.index.module_containment(module) else {
                continue;
            };
            if fd.noalloc && function >= local_start {
                refusals.push(refusal(
                    "LANG-8",
                    fd.site,
                    "a foreign signature is outside the checker, so it promises no `noalloc`",
                ));
            }
            // A frozen declaration's ItemRef indexes its publishing request.
            let handle_site = |header| {
                if function < local_start {
                    header
                } else {
                    self.handle_site(fd, header)
                }
            };
            let shape = headers.calls.entry(function).or_insert_with(|| CallShape {
                params: fd
                    .params
                    .iter()
                    .skip(1)
                    .map(|p| self.foreign_parameter(p))
                    .collect(),
                result: self.foreign_result(fd.result),
                release: None,
            });
            let Some(first) = fd.params.first() else {
                refusals.push(refusal(
                    "FFI-2",
                    fd.site,
                    "a foreign function takes Foreign first",
                ));
                continue;
            };
            let Some(interface_ty) = Marker::Interface.argument(self, first.ty) else {
                if first.ty != ERROR {
                    refusals.push(refusal(
                        "FFI-2",
                        first.site,
                        "a foreign function takes Foreign first",
                    ));
                }
                continue;
            };
            if first.mode != Mode::View || first.bytes {
                refusals.push(refusal(
                    "FFI-2",
                    first.site,
                    "the Foreign parameter has no mode",
                ));
                continue;
            }
            let Some(interface) = self.foreign_marker_decl(interface_ty, module) else {
                continue; // The written type owns the FFI-4 diagnostic.
            };
            match interfaces.entry(module) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(interface);
                    claim(
                        &mut names.interfaces,
                        interface,
                        fd.site,
                        "FFI-4",
                        "two foreign modules name one interface",
                        &mut refusals,
                    );
                }
                std::collections::btree_map::Entry::Occupied(entry)
                    if *entry.get() != interface =>
                {
                    refusals.push(refusal(
                        "FFI-2",
                        first.site,
                        "a foreign module names one interface",
                    ));
                    continue;
                }
                _ => {}
            }

            let contained = containment == Containment::Wasm;
            if contained && fd.waits {
                refusals.push(refusal(
                    "FFI-12",
                    fd.site,
                    "a contained function is never waits",
                ));
            }
            if matches!(
                containment,
                Containment::Native(ForeignThread::Own | ForeignThread::Initial)
            ) && !fd.waits
            {
                let path = &self.decls[interface.index()].path;
                refusals.push(refusal(
                    "FFI-7",
                    fd.site,
                    format!("a function of the pinned interface {path} is waits"),
                ));
            }
            let params = &fd.params[1..];
            let release = params.iter().any(|p| p.mode == Mode::Take);
            // Check the callable result with its roots. Lowering and the C
            // projection use the value result, which can differ on refused headers.
            let result = match self.types.kind(fd.callable) {
                TyKind::Fn(_, result, ..) => *result,
                _ => fd.result,
            };
            let result_shape = if result == fd.result {
                shape.result
            } else {
                self.foreign_result(result)
            };
            if release && (params.len() != 1 || !(result_shape.scalar_or_unit() || result == ERROR))
            {
                refusals.push(refusal(
                    "FFI-5",
                    fd.site,
                    "a release takes only Foreign and one take handle, and returns unit or a scalar",
                ));
                continue;
            }
            for (p, &abi) in params.iter().zip(&shape.params) {
                match (abi, p.mode, p.bytes) {
                    (
                        AbiType::Handle {
                            kind: raw_kind,
                            release,
                        },
                        Mode::View | Mode::Take,
                        false,
                    ) => {
                        if let Some(kind) = self.foreign_marker_decl(raw_kind, module) {
                            let site = handle_site(p.site);
                            note_kind(names, &mut uses, kind, site, false, release, &mut refusals);
                            if contained {
                                names.contained.insert(kind);
                            }
                            if release {
                                releases.insert(raw_kind, function);
                            }
                        }
                    }
                    (AbiType::Dir, Mode::View, false) if contained => refusals.push(refusal(
                        "FFI-12",
                        p.site,
                        "a contained function takes no Dir",
                    )),
                    (AbiType::List { element, .. }, Mode::View | Mode::Mut, false)
                        if !contained || element == Scalar::U8 => {}
                    (AbiType::Dir | AbiType::Scalar(_), Mode::View, false) => {}
                    _ if p.ty == ERROR => {}
                    _ => refusals.push(refusal(
                        "FFI-5",
                        p.site,
                        "parameter is not a foreign ABI type and mode",
                    )),
                }
            }
            if let AbiType::New(raw_kind) = result_shape {
                if let Some(kind) = self.foreign_marker_decl(raw_kind, module) {
                    let site = handle_site(fd.result_site);
                    note_kind(names, &mut uses, kind, site, true, false, &mut refusals);
                    if contained {
                        names.contained.insert(kind);
                    }
                }
            } else if result != ERROR && !result_shape.scalar_or_unit() {
                refusals.push(refusal(
                    "FFI-5",
                    fd.result_site,
                    "result is not a foreign ABI type",
                ));
            }
        }
        for use_ in uses.values() {
            if use_.releases > 1 || (use_.made && use_.releases == 0) {
                refusals.push(refusal(
                    "FFI-5",
                    use_.first_use,
                    "a made foreign handle kind has exactly one release",
                ));
            }
        }
        for shape in headers.calls.values_mut() {
            if let AbiType::New(kind) = shape.result {
                shape.release = releases.get(&kind).copied();
            }
        }
        (headers, refusals)
    }

    fn foreign_marker_decl(&self, ty: TyId, foreign: ModuleId) -> Option<DeclId> {
        let TyKind::Adt(d, args) = self.types.kind(ty) else {
            return None;
        };
        let decl = &self.decls[d.index()];
        let module = decl.site.module;
        (decl.visibility.is_public()
            && decl.opaque
            && decl.repr == Repr::Own
            && args.is_empty()
            && matches!(&decl.body, DeclBody::Record(fields) if fields.is_empty())
            && !self.index.module_is_foreign(module)
            && self.index.module_package(module) == self.index.module_package(foreign))
        .then_some(*d)
    }

    fn foreign_parameter(&self, param: &ParamDecl) -> AbiType {
        match self.types.kind(param.ty) {
            kind @ TyKind::Scalar(_) => ffi_scalar(kind).map_or(AbiType::Other, AbiType::Scalar),
            TyKind::Adt(d, args) => {
                let decl = &self.decls[d.index()];
                match args.as_slice() {
                    [element] if decl.role == Some(Role::List) => {
                        ffi_scalar(self.types.kind(*element)).map_or(AbiType::Other, |element| {
                            AbiType::List {
                                element,
                                mutable: param.mode == Mode::Mut,
                            }
                        })
                    }
                    [kind] if decl.role == Some(Role::ForeignHandle) => AbiType::Handle {
                        kind: *kind,
                        release: param.mode == Mode::Take,
                    },
                    [] if is_core_prelude(&decl.path, &["Dir"]) => AbiType::Dir,
                    _ => AbiType::Other,
                }
            }
            _ => AbiType::Other,
        }
    }

    fn foreign_result(&self, ty: TyId) -> AbiType {
        match self.types.kind(ty) {
            TyKind::Unit => AbiType::Unit,
            kind @ TyKind::Scalar(_) => ffi_scalar(kind).map_or(AbiType::Other, AbiType::Scalar),
            TyKind::Adt(d, args) if is_core_prelude(&self.decls[d.index()].path, &["Option"]) => {
                args.first()
                    .and_then(|&arg| Marker::Handle.argument(self, arg))
                    .map_or(AbiType::Other, AbiType::New)
            }
            _ => AbiType::Other,
        }
    }

    fn handle_site(&self, fd: &FnDecl, header: Site) -> Site {
        let item = self.item(fd.at);
        for i in item.range.nodes.clone() {
            let id = NodeId(i);
            let node = item.tree.node(id);
            if node.kind == NodeKind::TypePath
                && node.origin.span.start >= header.span.start
                && node.origin.span.end <= header.span.end
                && let Some(Target::Definition(def)) = self.target(fd.at, id)
                && let Some(Def::Type(decl)) = self.by_definition[def.0 as usize]
                && self.decls[decl.index()].role == Some(Role::ForeignHandle)
            {
                return self.site(fd.at, id);
            }
        }
        header
    }

    /// A contained module's handle kinds are marked so that `foreign.Ptr` of one is not
    /// send: its address names a place in one task's instance (FFI-12, FFI-13).
    fn mark_contained_kinds(&mut self) {
        let base = self.decls.base_len();
        let kinds: Vec<_> = self.foreign_names().contained.iter().copied().collect();
        for kind in kinds {
            if kind.index() >= base {
                self.decls[kind.index()].summary.contained = true;
            }
        }
    }

    pub(crate) fn mark_raw_handle_summaries(&mut self) {
        self.mark_contained_kinds();
        let base = self.decls.base_len();
        let mut work = Vec::new();
        for d in base..self.decls.len() {
            if self.decls[d].role == Some(Role::ForeignHandle) {
                self.decls[d].summary.holds |= H_RAW_HANDLE;
                work.push(d);
            }
        }
        if !self.pending.iter().any(|check| {
            matches!(
                check,
                crate::decls::Pending::ForeignMarker {
                    marker: Marker::Handle,
                    ..
                }
            )
        }) {
            return;
        }
        let mut dependents = vec![vec![]; self.decls.len() - base];
        for d in base..self.decls.len() {
            if owns_raw_handles(&self.decls[d]) {
                continue;
            }
            let mut already_raw = false;
            for field in self.decls[d].all_fields() {
                type_contains_row(&self.types, field.ty, &mut |row| {
                    let row = row.index();
                    if row < base {
                        already_raw |= self.decls[row].summary.holds & H_RAW_HANDLE != 0;
                    } else {
                        dependents[row - base].push(d);
                    }
                    false
                });
            }
            if already_raw && self.decls[d].summary.holds & H_RAW_HANDLE == 0 {
                self.decls[d].summary.holds |= H_RAW_HANDLE;
                work.push(d);
            }
        }
        while let Some(d) = work.pop() {
            for &using in &dependents[d - base] {
                if self.decls[using].summary.holds & H_RAW_HANDLE == 0 {
                    self.decls[using].summary.holds |= H_RAW_HANDLE;
                    work.push(using);
                }
            }
        }
    }

    pub(crate) fn check_raw_handle_positions(&mut self) {
        if !self.pending.iter().any(|check| {
            matches!(
                check,
                crate::decls::Pending::ForeignMarker {
                    marker: Marker::Handle,
                    ..
                }
            )
        }) {
            return;
        }
        let mut bad = Vec::new();
        for decl in self.decls.iter().skip(self.decls.base_len()) {
            if owns_raw_handles(decl) {
                continue;
            }
            if decl.repr == Repr::Resource && decl.visibility.is_public() && !decl.opaque {
                if decl.summary.holds & H_RAW_HANDLE != 0 {
                    bad.push(refusal(
                        "FFI-6",
                        decl.site,
                        "a public resource that holds a raw handle is opaque",
                    ));
                }
                continue;
            }
            for f in decl.all_fields() {
                if holds_raw_handle(&self.decls, &self.types, f.ty) {
                    bad.push(refusal(
                        "FFI-6",
                        f.site,
                        "a raw handle field requires an owning resource",
                    ));
                }
            }
            if let DeclBody::Alias(ty) = decl.body
                && holds_raw_handle(&self.decls, &self.types, ty)
            {
                bad.push(refusal(
                    "FFI-6",
                    decl.site,
                    "a type alias cannot hold a raw handle",
                ));
            }
        }
        for fd in self.fns.iter().skip(self.fns.base_len()) {
            if fd.drop_of.is_some() || self.index.module_is_foreign(fd.site.module) {
                continue;
            }
            let in_signature = |ty| {
                holds_raw_handle(&self.decls, &self.types, ty)
                    && (fd.visibility.is_public() || !self.raw_value_type(ty))
            };
            for param in &fd.params {
                if in_signature(param.ty) {
                    bad.push(refusal(
                        "FFI-6",
                        param.site,
                        "a raw handle cannot appear in this signature",
                    ));
                }
            }
            if in_signature(fd.result) {
                bad.push(refusal(
                    "FFI-6",
                    fd.result_site,
                    "a raw handle cannot appear in this signature",
                ));
            }
        }
        for c in self.constants.iter().skip(self.constants.base_len()) {
            if holds_raw_handle(&self.decls, &self.types, c.ty) {
                let item = self.item(c.at);
                let nodes = item.tree.children(item.root);
                let site = self.site(c.at, nodes[nodes.len() - 2]);
                bad.push(refusal(
                    "FFI-6",
                    site,
                    "a constant cannot hold a raw handle",
                ));
            }
        }
        self.refusals.extend(bad);
    }

    fn raw_value_type(&self, ty: TyId) -> bool {
        match self.types.kind(ty) {
            TyKind::Adt(row, args) if self.decls[row.index()].structural => {
                args.iter().all(|&arg| self.raw_value_type(arg))
            }
            TyKind::Tuple(items) => items.iter().all(|&item| self.raw_value_type(item)),
            TyKind::Adt(row, _) if self.decls[row.index()].role == Some(Role::ForeignHandle) => {
                true
            }
            _ => !holds_raw_handle(&self.decls, &self.types, ty),
        }
    }
}

fn owns_raw_handles(decl: &TypeDecl) -> bool {
    decl.repr == Repr::Resource
        && decl.finalizer.is_some()
        && (!decl.visibility.is_public() || decl.opaque)
}

pub(crate) fn holds_raw_handle(decls: &Rows<TypeDecl>, types: &impl TyRead, ty: TyId) -> bool {
    type_contains_row(types, ty, &mut |row| {
        let decl = &decls[row.index()];
        decl.summary.holds & H_RAW_HANDLE != 0 || decl.role == Some(Role::ForeignHandle)
    })
}

fn type_contains_row(types: &impl TyRead, ty: TyId, test: &mut impl FnMut(DeclId) -> bool) -> bool {
    match types.kind(ty) {
        TyKind::Adt(decl, args) => {
            test(*decl) || args.iter().any(|&arg| type_contains_row(types, arg, test))
        }
        TyKind::Tuple(items) => items
            .iter()
            .any(|&item| type_contains_row(types, item, test)),
        TyKind::Anchored(item, _) | TyKind::Array(item, _) | TyKind::View(item) => {
            type_contains_row(types, *item, test)
        }
        TyKind::Fn(params, result, ..) => {
            params
                .iter()
                .any(|&(_, param)| type_contains_row(types, param, test))
                || type_contains_row(types, *result, test)
        }
        _ => false,
    }
}

fn claim(
    table: &mut BTreeMap<DeclId, Site>,
    decl: DeclId,
    site: Site,
    rule: &str,
    message: &str,
    refusals: &mut Vec<Refusal>,
) {
    match table.entry(decl) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(site);
        }
        std::collections::btree_map::Entry::Occupied(entry)
            if entry.get().module != site.module =>
        {
            let mut r = refusal(rule, site, message);
            r.causal
                .push(hirsel_core_resolve::Cause::declared(*entry.get()));
            refusals.push(r);
        }
        _ => {}
    }
}

fn note_kind(
    names: &mut Names,
    uses: &mut BTreeMap<(ModuleId, DeclId), KindUse>,
    kind: DeclId,
    site: Site,
    made: bool,
    release: bool,
    refusals: &mut Vec<Refusal>,
) {
    let kind_use = match uses.entry((site.module, kind)) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            claim(
                &mut names.kinds,
                kind,
                site,
                "FFI-6",
                "two foreign interfaces name one handle kind",
                refusals,
            );
            entry.insert(KindUse {
                first_use: site,
                made: false,
                releases: 0,
            })
        }
        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
    };
    kind_use.made |= made;
    kind_use.releases += u32::from(release);
}

/// The bounds mask of a type: `foreign.Ptr[K]` of a contained module's kind K is an address
/// in one task's instance, so it is not send (FFI-12). As a raw handle it is already neither
/// shareable nor cross.
pub(crate) fn contained_mask(decls: &Rows<TypeDecl>, t: &impl TyRead, row: &TyKind) -> u16 {
    match row {
        TyKind::Adt(d, args) if decls[d.index()].role == Some(Role::ForeignHandle) => {
            match args.as_slice() {
                [kind]
                    if matches!(t.kind(*kind),
                    TyKind::Adt(k, _) if decls[k.index()].summary.contained) =>
                {
                    !crate::decls::SEND
                }
                _ => u16::MAX,
            }
        }
        _ => u16::MAX,
    }
}
