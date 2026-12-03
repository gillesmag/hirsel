//! The PROG-9 descriptors and revision carriers a run installs.
use super::*;

impl<'m, H: Host<'m>> Machine<'m, H> {
    /// Read the revision carrier addressed by a Code descriptor (PROG-9).
    pub(super) fn code_revision(&mut self, code: u64, dest: u64) -> u64 {
        let descriptor = code & !1;
        if descriptor == 0 {
            return 0;
        }
        let revision = descriptor.wrapping_add(self.load(descriptor + 16, 8));
        let length = if revision == 0 {
            0
        } else {
            self.load(revision, 8)
        };
        if length == 0 {
            return 0;
        }
        self.store(dest, 8, revision + 8);
        self.store(dest + 8, 8, length);
        self.store(dest + 16, 8, 0);
        1
    }

    /// One descriptor per described instance, as the linker keeps one per program:
    /// `{code, length, revision}` then the identity bytes, where `code` and
    /// `revision` are the distances from the descriptor to a function token
    /// and to its revision root's carrier (`Module::revision_root`): a length
    /// word then the 32 bytes from `revisions` or an intrinsic's revision,
    /// else zeros.
    /// Then note every inline array field type.
    pub(super) fn install_descriptors(&mut self, revisions: Option<&Revisions>) {
        let mut by_code = HashMap::new();
        let mut carriers = HashMap::new();
        for body in self.m.functions.iter().filter_map(|f| f.body.as_ref()) {
            for inst in &body.insts {
                let Inst::DescriptorRef {
                    function, identity, ..
                } = *inst
                else {
                    continue;
                };
                if self.descriptors[function.index()] != 0 {
                    continue;
                }
                let code = self.m.descriptor_identity(function);
                let at = if let Some(&at) = by_code.get(&code) {
                    at
                } else {
                    let root = self.m.revision_root(function);
                    let carrier = *carriers.entry(root.identity().digest()).or_insert_with(|| {
                        let at = self.block(40, None, 0, None);
                        let revision = match &root {
                            RevisionRoot::Item(identity) => {
                                revisions.and_then(|r| r.get(&identity.digest())).copied()
                            }
                            RevisionRoot::Intrinsic(identity) => Some(intrinsic_revision(identity)),
                        };
                        if let Some(revision) = revision {
                            let bytes = &mut self.mem[split(at).0].bytes;
                            bytes[..8].copy_from_slice(&32u64.to_le_bytes());
                            bytes[8..].copy_from_slice(&revision.0);
                        }
                        self.mem[split(at).0].fixed = true;
                        at
                    });
                    let bytes = self.m.statics[identity.index()].literal_bytes().unwrap();
                    let at = self.block(24 + bytes.len() as u64, None, 0, None);
                    let token = FN_BASE + u64::from(function.0);
                    let mut block = Vec::with_capacity(24 + bytes.len());
                    block.extend_from_slice(&token.wrapping_sub(at).to_le_bytes());
                    block.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
                    block.extend_from_slice(&carrier.wrapping_sub(at).to_le_bytes());
                    block.extend_from_slice(bytes);
                    self.mem[split(at).0].bytes = block;
                    self.mem[split(at).0].fixed = true;
                    by_code.insert(code, at);
                    at
                };
                self.descriptors[function.index()] = at;
            }
        }
        for shape in &self.m.types {
            let fields: Vec<&hirsel_core_layout::Field> = match &shape.body {
                Shaped::Record(f) => f.iter().collect(),
                Shaped::Variant(c) => c.iter().flat_map(|c| &c.fields).collect(),
            };
            for f in fields {
                collect_arrays(&f.ty, &mut self.arrays);
            }
        }
        self.array_steps = (self.arrays.iter())
            .map(|(e, _)| (self.stride(e), self.at_field(e)))
            .collect();
    }
}

fn collect_arrays(ty: &FieldTy, out: &mut Vec<(FieldTy, u64)>) {
    if let FieldTy::View(inner) = ty {
        collect_arrays(inner, out);
    } else if let FieldTy::Array(e, n) = ty {
        if !out.iter().any(|(x, k)| x == &**e && k == n) {
            out.push(((**e).clone(), *n));
        }
        collect_arrays(e, out);
    }
}
