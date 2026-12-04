use super::*;
use hirsel_core_front::{DeclBody, DeclId, Local, Mode, Repr, TyId, TyKind, TyRead};

/// The artifact's state type and what the selected exports showed of it.
pub(super) struct State<'a> {
    path: &'a DefPath,
    seen: Option<TyId>,
    opens: bool,
}

impl<'a> State<'a> {
    pub(super) fn new(
        program: &Program<'_>,
        package: &PackageId,
        path: &'a DefPath,
    ) -> io::Result<Self> {
        let Some(decl) = program.decl(path).filter(|_| &path.0.package == package) else {
            return Err(io::Error::other(
                "compute_state: expected a closed owned type",
            ));
        };
        if !decl.generics.is_empty()
            || decl.repr != Repr::Own
            || matches!(decl.body, DeclBody::Alias(_))
        {
            return Err(io::Error::other(
                "compute_state: expected a closed owned type",
            ));
        }
        // The generated adapters live in their own package and name the type.
        if !decl.visibility.is_public() {
            return Err(io::Error::other("compute_state: expected a public type"));
        }
        Ok(Self {
            path,
            seen: None,
            opens: false,
        })
    }

    pub(super) fn path(&self) -> &DefPath {
        self.path
    }

    fn is(&mut self, program: &Program<'_>, ty: TyId) -> bool {
        let state = matches!(program.types.kind(ty), TyKind::Adt(id, args)
            if args.is_empty() && program.decls[id.index()].path == *self.path);
        if state {
            self.seen = Some(ty);
        }
        state
    }

    /// Whether `ty` holds the state type anywhere, itself included.
    fn within(&self, program: &Program<'_>, ty: TyId, active: &mut BTreeSet<DeclId>) -> bool {
        match program.types.kind(ty) {
            TyKind::Tuple(items) => items.iter().any(|&t| self.within(program, t, active)),
            TyKind::Array(t, _) | TyKind::View(t) => self.within(program, *t, active),
            TyKind::Anchored(t, root) => {
                self.within(program, *t, active) || self.within(program, *root, active)
            }
            TyKind::Fn(parameters, result, ..) => {
                parameters
                    .iter()
                    .any(|&(_, t)| self.within(program, t, active))
                    || self.within(program, *result, active)
            }
            TyKind::Adt(id, args) => {
                let decl = &program.decls[id.index()];
                if decl.path == *self.path || args.iter().any(|&t| self.within(program, t, active))
                {
                    return true;
                }
                active.insert(*id)
                    && match decl.body {
                        DeclBody::Alias(t) => self.within(program, t, active),
                        _ => decl
                            .all_fields()
                            .any(|field| self.within(program, field.ty, active)),
                    }
            }
            _ => false,
        }
    }

    fn outside(&self, program: &Program<'_>, ty: TyId) -> bool {
        self.within(program, ty, &mut BTreeSet::new())
    }

    /// The checks of the type itself, once every export has been read.
    pub(super) fn finish(&self, program: &Program<'_>, packet_fixture: bool) -> io::Result<()> {
        let fail = |why: String| io::Error::other(format!("compute_state: {why}"));
        let Some(ty) = self.seen.filter(|_| self.opens) else {
            return Err(fail("no open export".into()));
        };
        let name = program.types.layout_name(&program.decls, ty);
        if crate::reachability::authority::held_capabilities(program, ty) != 0 {
            return Err(fail(format!("state carries a capability in {name}")));
        }
        if crate::reachability::authority::holds_function(program, ty) {
            return Err(fail(format!("state carries a callable in {name}")));
        }
        if packet_fixture {
            handles::check_packet_types(program, ty).map_err(&fail)?;
        }
        let mut types = Local::new(&program.types);
        let mut emitter = hirsel_core_front::Emitter::new();
        emitter
            .closed_function(
                program,
                &mut types,
                &DefPath::from_full("core@1/core/drop").unwrap(),
                &[ty],
            )
            .map_err(|why| fail(why.into()))?;
        emitter.seal();
        for row in &emitter.module.types {
            handles::check(row, packet_fixture)
                .map_err(|why| fail(format!("state carries {why}")))?;
        }
        Ok(())
    }
}

pub(super) fn export(
    program: &Program<'_>,
    path: &DefPath,
    mut state: Option<&mut State<'_>>,
    packet_fixture: bool,
    resolver: &mut hirsel_core_materialize::Resolver,
) -> io::Result<ComputeExport> {
    let fail = |why: &str| io::Error::other(format!("{path}: {why}"));
    let function = program
        .function(path)
        .ok_or_else(|| fail("expected a function"))?;
    if let Some(how) = program.index.module_containment(function.site.module) {
        return Err(fail(&format!("{} foreign call", how.name())));
    }
    if function.waits || function.is_test || !function.generics.is_empty() {
        return Err(fail("compute requires a closed synchronous function"));
    }
    if !function.anchors.is_empty() || !function.region_anchors.is_empty() {
        return Err(fail("compute requires an owned result"));
    }
    let mut role = Role::Call;
    let mut params = function.params.as_slice();
    if let (Some(state), Some(first)) = (state.as_deref_mut(), params.first())
        && state.is(program, first.ty)
    {
        role = match first.mode {
            Mode::Mut => Role::Step,
            Mode::Take => return Err(fail("take state parameter")),
            _ => Role::View,
        };
        params = &params[1..];
    }
    if params.iter().any(|param| param.mode == Mode::Mut) {
        return Err(fail("mutable export parameter"));
    }
    // An open's result is the state, or a `Result` whose success type is.
    let mut made = None;
    if let Some(state) = state.as_deref_mut() {
        if params.iter().any(|param| state.outside(program, param.ty)) {
            return Err(fail("state type outside the state position"));
        }
        if role == Role::Call {
            if state.is(program, function.result) {
                made = Some(None);
            } else if let TyKind::Adt(id, args) = program.types.kind(function.result)
                && program.decls[id.index()].path.is_core("core.Result")
                && let [ok, error] = args.as_slice()
                && state.is(program, *ok)
            {
                made = Some(Some((*id, *error)));
            }
        }
        let rest = match made {
            Some(None) => None,
            Some(Some((_, error))) => Some(error),
            None => Some(function.result),
        };
        if rest.is_some_and(|ty| state.outside(program, ty)) {
            return Err(fail("state type outside the state position"));
        }
        if made.is_some() {
            role = Role::Open;
            state.opens = true;
        }
    }
    if packet_fixture && role == Role::Open {
        let takes_secret = |param: &hirsel_core_front::ParamDecl| {
            param.mode == Mode::Take
                && matches!(program.types.kind(param.ty), TyKind::Adt(id, args)
                    if args.is_empty() && program.decls[id.index()].path.is_core("core.Secret"))
        };
        let [send, receive, rest @ ..] = params else {
            return Err(fail(
                "packet fixture open requires two leading owned Secret parameters",
            ));
        };
        if !takes_secret(send) || !takes_secret(receive) {
            return Err(fail(
                "packet fixture open requires two leading owned Secret parameters",
            ));
        }
        params = rest;
    }
    let mut codecs = BTreeSet::new();
    let admit = |ty: TyId| {
        let name = program.types.layout_name(&program.decls, ty);
        if crate::reachability::authority::held_capabilities(program, ty) != 0 {
            return Err(fail(&format!("boundary carries a capability in {name}")));
        }
        if crate::reachability::authority::holds_function(program, ty) {
            return Err(fail(&format!("boundary carries a callable in {name}")));
        }
        if matches!(
            program.kind(ty),
            hirsel_core_front::Kind::Resource
                | hirsel_core_front::Kind::Scoped
                | hirsel_core_front::Kind::Region
        ) {
            return Err(fail(&format!("resource or borrowed boundary type {name}")));
        }
        Ok(name)
    };
    let mut parameters = Vec::new();
    for param in params {
        let name = admit(param.ty)?;
        parameters.push(
            schema::checked(program, param.ty, &mut codecs, resolver)
                .map_err(|why| fail(&format!("{name}: {why}")))?,
        );
    }
    let result = match made {
        None => {
            let name = admit(function.result)?;
            schema::checked(program, function.result, &mut codecs, resolver)
                .map_err(|why| fail(&format!("{name}: {why}")))?
        }
        Some(error) => {
            let name = match error {
                Some((_, error)) => admit(error)?,
                None => String::new(),
            };
            schema::opened(program, error, &mut codecs, resolver)
                .map_err(|why| fail(&format!("{name}: {why}")))?
        }
    };
    Ok(ComputeExport {
        definition: path.clone(),
        stub_path: path
            .0
            .modules
            .iter()
            .chain([&path.0.name])
            .cloned()
            .collect(),
        role,
        modes: params.iter().map(|p| p.mode).collect(),
        parameter_names: params
            .iter()
            .map(|p| program.index.symbols.text(p.name).to_owned())
            .collect(),
        parameters,
        result,
        codecs,
    })
}
