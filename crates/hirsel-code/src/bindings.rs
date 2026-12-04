//! The PACK-17 binding contract of an installed Place image: where its activation
//! and its table's functions are, and which closed adapter a row's descriptor names.
use super::{ImageEntries, Installed, Refusal};
use hirsel_core_ids::module_build::ExportSelection;
use hirsel_mod::{BindingCandidate, EntryRole, Module};

/// The private, same-image transfer from the registration table to its factory.
#[derive(Clone, Copy)]
pub struct BindingHandoff {
    pub identity: hirsel_core_ids::ContentHash,
    pub descriptor: usize,
    pub entry: usize,
    pub output: hirsel_core_ids::ContentHash,
}

/// Native addresses of one installed Place's activation and binding table
/// functions. It keeps the image installed.
pub struct Bindings {
    image: Installed,
    /// Closed registration named by the activation root.
    pub registration: ExportSelection,
    pub schema: Option<hirsel_core_ids::ContentHash>,
    /// Private factory entry in the native process-entry ABI, pinned by this installation.
    pub serving_factory: Option<usize>,
    /// `activate(context, table, n_place) -> status`.
    pub activator: usize,
    /// `fact(context, out, table, row, field) -> status`.
    pub fact: usize,
    /// `key(context, out, table, row, at) -> status`.
    pub key: usize,
    /// `release(context, out, table) -> status`.
    pub release: usize,
    /// Descriptor and entry addresses and the verified return type.
    pub handoff: Option<BindingHandoff>,
    pub size: usize,
    pub align: usize,
    candidates: Box<[BindingCandidate]>,
    /// Each candidate's descriptor address, sorted, with its row in `candidates`.
    described: Box<[(usize, usize)]>,
}

impl Installed {
    /// The binding contract of this image, whose module is `bytes`. A module with
    /// no activation has none.
    pub fn bindings(&self, bytes: &[u8]) -> Result<Option<Bindings>, Refusal> {
        if hirsel_mod::digest(bytes) != self.0.digest {
            return Err(Refusal::Mismatch("binding module"));
        }
        self.directory(&Module::parse(bytes).map_err(Refusal::Malformed)?)
    }

    /// The binding contract of this image read from `module`, the parsed bytes
    /// its digest names.
    pub(crate) fn directory(&self, module: &Module<'_>) -> Result<Option<Bindings>, Refusal> {
        let Some(table) = module.binding_table().map_err(Refusal::Malformed)? else {
            return Ok(None);
        };
        let descriptor = module
            .registration()
            .map_err(Refusal::Malformed)?
            .ok_or(Refusal::NoEntry)?;
        let registration =
            ExportSelection::from_descriptor(descriptor.identity).ok_or(Refusal::NoEntry)?;
        if !matches!(self.0.entries, ImageEntries::Native { .. }) {
            return Err(Refusal::Unsupported);
        }
        // PACK-14 keeps descriptors bound only within the image after its roots,
        // in identity order.
        let locals: Vec<_> = module
            .entry_records()
            .filter(|entry| entry.role == EntryRole::LocalCallable)
            .collect();
        let activator = module
            .spans()
            .enumerate()
            .find(|(i, _)| module.name(*i) == hirsel_mod::ACTIVATOR)
            .map(|(_, span)| span.start)
            .ok_or(Refusal::NoEntry)?;
        let candidates: Box<[_]> = module
            .binding_candidates()
            .map_err(Refusal::Malformed)?
            .into_iter()
            .flatten()
            .collect();
        let mut described = Vec::with_capacity(candidates.len());
        for (row, candidate) in candidates.iter().enumerate() {
            let entry = locals
                .binary_search_by_key(&candidate.identity, |entry| entry.identity)
                .ok()
                .map(|at| &locals[at])
                .filter(|entry| entry.text == candidate.adapter)
                .ok_or(Refusal::NoEntry)?;
            described.push((self.0.data + entry.descriptor as usize, row));
        }
        described.sort_unstable();
        let text = |offset: u32| self.0.text + offset as usize;
        Ok(Some(Bindings {
            image: self.clone(),
            registration,
            schema: table.schema,
            serving_factory: module
                .entries()
                .find(|entry| entry.role == EntryRole::ServingFactory)
                .map(|entry| text(entry.text)),
            activator: text(activator),
            fact: text(table.fact),
            key: text(table.key),
            release: text(table.release),
            handoff: table
                .handoff
                .map(|h| {
                    let row = locals
                        .iter()
                        .find(|e| e.descriptor == h.descriptor)
                        .ok_or(Refusal::NoEntry)?;
                    Ok::<_, Refusal>(BindingHandoff {
                        identity: row.identity,
                        descriptor: self.0.data + h.descriptor as usize,
                        entry: text(row.text),
                        output: h.output,
                    })
                })
                .transpose()?,
            size: table.size as usize,
            align: table.align as usize,
            candidates,
            described: described.into(),
        }))
    }
}

impl Bindings {
    /// Closed PACK-15 candidates in the admitted image directory.
    pub fn candidates(&self) -> &[BindingCandidate] {
        &self.candidates
    }

    /// The checked candidate whose local callable descriptor is at `descriptor`,
    /// and its adapter's address.
    pub fn candidate(&self, descriptor: usize) -> Option<(&BindingCandidate, usize)> {
        let at = self
            .described
            .binary_search_by_key(&descriptor, |row| row.0)
            .ok()?;
        let candidate = &self.candidates[self.described[at].1];
        Some((candidate, self.image.0.text + candidate.adapter as usize))
    }

    /// The image these addresses are in.
    pub fn image(&self) -> &Installed {
        &self.image
    }
}
