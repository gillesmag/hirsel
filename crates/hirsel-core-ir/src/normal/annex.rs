//! A body's annex: its positions and hints, in the body's row orders.
use super::*;

/// Source signature facts that are erased by lowering but required for role admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportDeclaration {
    pub public: bool,
    pub waits: bool,
    /// Includes parameters that lower to no words.
    pub parameters: u32,
    /// The capabilities carried by the parameter types, in GrantKind bit order.
    pub capability_kinds: u32,
    /// PACK-15 closed source signature and adapter.
    pub adapter: ContentHash,
}

impl Wire for ExportDeclaration {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        self.public.write(out);
        self.waits.write(out);
        self.parameters.write(out);
        self.capability_kinds.write(out);
        self.adapter.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            public: Wire::read(input)?,
            waits: Wire::read(input)?,
            parameters: Wire::read(input)?,
            capability_kinds: Wire::read(input)?,
            adapter: Wire::read(input)?,
        })
    }
}

/// A parameter of the checked entry declaration, before lowering to a word.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EntryParameter {
    pub ty: String,
    pub name: String,
}

impl EntryParameter {
    pub fn foreign_interface(&self) -> Option<&str> {
        self.ty
            .strip_prefix("core@1/core/Foreign[")
            .and_then(|ty| ty.strip_suffix(']'))
    }
}

/// A source position resolved against the current checked sources.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Site {
    pub file: std::sync::Arc<str>,
    pub line: u32,
    pub column: u32,
    pub digest: ContentHash,
}

/// A body's source positions and hints, indexed by canonical function number.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Annex(
    pub Vec<Option<FunctionAnnex>>,
    /// The entry's ordered parameter types and startup diagnostic names.
    pub Option<Vec<EntryParameter>>,
    /// A program entry's error description (PROG-3), opaque to the IR.
    pub Option<Vec<u8>>,
    pub Option<ExportDeclaration>,
);

impl Wire for EntryParameter {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        self.ty.write(out);
        self.name.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            ty: Wire::read(input)?,
            name: Wire::read(input)?,
        })
    }
}

impl Annex {
    pub fn sites(&self) -> impl Iterator<Item = &Site> {
        self.0.iter().flatten().flat_map(|function| {
            function
                .instructions
                .iter()
                .chain(&function.terminators)
                .flatten()
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let empty = Module::default();
        let mut order = ModuleOrder::new(&empty);
        let mut out = Write::module(&mut order);
        out.bytes.extend_from_slice(ANNEX_MAGIC);
        let files = self
            .sites()
            .map(|site| (site.file.clone(), site.digest))
            .collect::<std::collections::BTreeSet<_>>();
        out.count(files.len());
        for (index, (file, digest)) in files.into_iter().enumerate() {
            file.write(&mut out);
            digest.write(&mut out);
            out.site_files.insert((file, digest), index);
        }
        out.count(self.0.len());
        for function in &self.0 {
            function.is_some().write(&mut out);
            if let Some(function) = function {
                function.instructions.write(&mut out);
                function.terminators.write(&mut out);
            }
        }
        for function in self.0.iter().flatten() {
            function.decisions.write(&mut out);
            function.cold_calls.write(&mut out);
            function.cold_edges.write(&mut out);
            out.count(function.callable_parameters.len());
            for &parameter in &function.callable_parameters {
                out.count(parameter as usize);
            }
        }
        self.1.write(&mut out);
        self.2.is_some().write(&mut out);
        if let Some(error) = &self.2 {
            out.count(error.len());
            out.raw(error);
        }
        self.3.write(&mut out);
        out.bytes
    }

    /// Read the annex sections and check their shape against the decoded body.
    pub fn decode(bytes: &[u8], body: &Module, budget: &Debit<'_>) -> DecodeResult<Self> {
        let annex = Self::read_frame(bytes, body.functions.len(), budget)?;
        let Self(functions, parameters, error, export) = &annex;
        let parameters_match = (error.is_none() || parameters.is_some())
            && parameters.as_ref().is_none_or(|parameters| {
                body.functions.first().is_some_and(|entry| {
                    parameters.len() == body.signatures[entry.signature.index()].params.len()
                })
            });
        let matches = parameters_match
            && export.as_ref().is_none_or(|export| {
                body.functions.first().is_some_and(|entry| {
                    export.parameters as usize
                        >= body.signatures[entry.signature.index()].params.len()
                })
            })
            && functions.len() == body.functions.len()
            && functions
                .iter()
                .zip(&body.functions)
                .all(|(annex, function)| match (annex, &function.body) {
                    (None, None) => true,
                    (Some(annex), Some(body)) => {
                        let params = body.blocks[0].params.get(&body.pools.values).unwrap();
                        annex.instructions.len() == body.insts.len()
                            && annex.terminators.len() == body.terminators.len()
                            && annex.decisions.len() == body.terminators.len()
                            && annex
                                .decisions
                                .iter()
                                .zip(&annex.terminators)
                                .zip(&body.terminators)
                                .all(|((&decision, site), terminator)| {
                                    !decision
                                        || (site.is_some()
                                            && matches!(
                                                terminator,
                                                Terminator::Branch { .. }
                                                    | Terminator::Switch { .. }
                                            ))
                                })
                            && annex.cold_calls.len() == body.calls.len()
                            && annex.cold_edges.len() == body.edges.len()
                            && annex.callable_parameters.windows(2).all(|v| v[0] < v[1])
                            && annex.callable_parameters.iter().all(|&v| {
                                params.contains(&ValueId(v)) && body.values[v as usize] == Ty::Ptr
                            })
                            && annex
                                .instructions
                                .iter()
                                .chain(&annex.terminators)
                                .flatten()
                                .all(|site| site.line != 0 && site.column != 0)
                    }
                    _ => false,
                });
        if !matches {
            return Err(DecodeError::Malformed("annex does not match body"));
        }
        Ok(annex)
    }

    /// Decode a frame whose shape was already verified against the exact body
    /// at installation. Both content digests must match the installation record.
    pub fn read_frame(bytes: &[u8], functions: usize, budget: &Debit<'_>) -> DecodeResult<Self> {
        let mut input = Read::new(bytes, ANNEX_MAGIC, budget)?;
        let files = input.count()?;
        input.site_files =
            input.read_vec(files, |input| Ok((Wire::read(input)?, Wire::read(input)?)))?;
        let len = input.count()?;
        if len != functions {
            return Err(DecodeError::Malformed("annex does not match body"));
        }
        let mut functions = input.read_vec(len, |input| {
            bool::read(input)?
                .then(|| {
                    Ok(FunctionAnnex {
                        instructions: Wire::read(input)?,
                        terminators: Wire::read(input)?,
                        decisions: vec![],
                        cold_calls: vec![],
                        cold_edges: vec![],
                        callable_parameters: vec![],
                    })
                })
                .transpose()
        })?;
        for function in functions.iter_mut().flatten() {
            function.decisions = Wire::read(&mut input)?;
            function.cold_calls = Wire::read(&mut input)?;
            function.cold_edges = Wire::read(&mut input)?;
            let len = input.count()?;
            function.callable_parameters = input.read_vec(len, Read::index)?;
        }
        let parameters: Option<Vec<EntryParameter>> = Wire::read(&mut input)?;
        let error = bool::read(&mut input)?
            .then(|| {
                let n = input.count()?;
                input.budget.charge_bytes(n)?;
                Ok(input.take(n)?.to_vec())
            })
            .transpose()?;
        let export = Option::<ExportDeclaration>::read(&mut input)?;
        input.end()?;
        Ok(Self(functions, parameters, error, export))
    }

    pub fn hash(&self) -> ContentHash {
        ContentHash::of_parts(ANNEX_HASH_DOMAIN, [&self.encode()[..]])
    }
}

/// A function's annex with its blocks, calls and edges taken in the given
/// row orders and its values renumbered by `value`.
pub(super) fn annex_in_order(
    module: &Module,
    body: &Body,
    blocks: impl Iterator<Item = usize> + Clone,
    value: impl Fn(usize) -> u32,
    calls: impl Iterator<Item = usize>,
    edges: impl Iterator<Item = usize>,
    sources: &SourcePositions<'_>,
) -> FunctionAnnex {
    let site = |anchor| retained::resolve_site(&module.items, sources, anchor);
    let mut callable_parameters: Vec<_> = body
        .callable_parameters
        .iter()
        .map(|parameter| value(parameter.index()))
        .collect();
    callable_parameters.sort_unstable();
    callable_parameters.dedup();
    let blocks = blocks.map(|row| &body.blocks[row]);
    retained::decided(FunctionAnnex {
        instructions: blocks
            .clone()
            .flat_map(|block| {
                PoolRange::new(block.insts.start, block.insts.len)
                    .get(&body.inst_anchors)
                    .unwrap()
                    .iter()
                    .copied()
                    .map(site)
            })
            .collect(),
        terminators: blocks.clone().map(|block| site(block.anchor)).collect(),
        decisions: blocks.map(|block| block.decision).collect(),
        cold_calls: calls.map(|row| body.calls[row].cold).collect(),
        cold_edges: edges.map(|row| body.edges[row].cold).collect(),
        callable_parameters,
    })
}
