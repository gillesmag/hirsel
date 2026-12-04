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

/// The checked binding directory of one installed Place image. Its rows are
/// offsets into the image's text and data, resolved under the installation pin
/// it holds, so one directory serves every generation of that installation.
pub struct Bindings {
    image: Installed,
    /// Closed registration named by the activation root.
    registration: ExportSelection,
    schema: Option<hirsel_core_ids::ContentHash>,
    serving_factory: Option<usize>,
    activator: usize,
    fact: usize,
    key: usize,
    release: usize,
    /// `(identity, descriptor offset, entry offset, output)`.
    handoff: Option<(
        hirsel_core_ids::ContentHash,
        usize,
        usize,
        hirsel_core_ids::ContentHash,
    )>,
    size: usize,
    align: usize,
    candidates: Box<[BindingCandidate]>,
    /// Each candidate's descriptor offset in the data, sorted, with its row in `candidates`.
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
            .map(|(_, span)| span.start as usize)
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
            described.push((entry.descriptor as usize, row));
        }
        described.sort_unstable();
        Ok(Some(Bindings {
            image: self.clone(),
            registration,
            schema: table.schema,
            serving_factory: module
                .entries()
                .find(|entry| entry.role == EntryRole::ServingFactory)
                .map(|entry| entry.text as usize),
            activator,
            fact: table.fact as usize,
            key: table.key as usize,
            release: table.release as usize,
            handoff: table
                .handoff
                .map(|h| {
                    let row = locals
                        .iter()
                        .find(|e| e.descriptor == h.descriptor)
                        .ok_or(Refusal::NoEntry)?;
                    Ok::<_, Refusal>((
                        row.identity,
                        h.descriptor as usize,
                        row.text as usize,
                        h.output,
                    ))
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
    fn text(&self, offset: usize) -> usize {
        self.image.0.text + offset
    }

    /// Closed registration named by the activation root.
    pub fn registration(&self) -> &ExportSelection {
        &self.registration
    }

    pub fn schema(&self) -> Option<hirsel_core_ids::ContentHash> {
        self.schema
    }

    /// Private factory entry in the native process-entry ABI.
    pub fn serving_factory(&self) -> Option<usize> {
        self.serving_factory.map(|offset| self.text(offset))
    }

    /// `activate(context, table, n_place) -> status`.
    pub fn activator(&self) -> usize {
        self.text(self.activator)
    }

    /// `fact(context, out, table, row, field) -> status`.
    pub fn fact(&self) -> usize {
        self.text(self.fact)
    }

    /// `key(context, out, table, row, at) -> status`.
    pub fn key(&self) -> usize {
        self.text(self.key)
    }

    /// `release(context, out, table) -> status`.
    pub fn release(&self) -> usize {
        self.text(self.release)
    }

    /// Descriptor and entry addresses and the verified return type.
    pub fn handoff(&self) -> Option<BindingHandoff> {
        self.handoff
            .map(|(identity, descriptor, entry, output)| BindingHandoff {
                identity,
                descriptor: self.image.0.data + descriptor,
                entry: self.text(entry),
                output,
            })
    }

    /// The table's `(size, align)`.
    pub fn layout(&self) -> (usize, usize) {
        (self.size, self.align)
    }

    /// Closed PACK-15 candidates in the admitted image directory.
    pub fn candidates(&self) -> &[BindingCandidate] {
        &self.candidates
    }

    /// The checked candidate whose local callable descriptor is at `descriptor`,
    /// and its adapter's address.
    pub fn candidate(&self, descriptor: usize) -> Option<(&BindingCandidate, usize)> {
        let offset = descriptor.checked_sub(self.image.0.data)?;
        let at = self
            .described
            .binary_search_by_key(&offset, |row| row.0)
            .ok()?;
        let candidate = &self.candidates[self.described[at].1];
        Some((candidate, self.text(candidate.adapter as usize)))
    }

    /// The image these addresses are in.
    pub fn image(&self) -> &Installed {
        &self.image
    }
}
