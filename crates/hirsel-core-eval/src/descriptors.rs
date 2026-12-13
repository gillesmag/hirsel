use super::*;

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn read_code(&mut self, address: AddressId, p: u64, pack: bool) -> u64 {
        let p = if pack { p & !1 } else { p };
        self.touch(address, p, 8, false);
        p.wrapping_add(self.read_scalar(p, 8))
    }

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

    pub(super) fn install_descriptors(&mut self, revisions: Option<&Revisions>) -> X<()> {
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
                    let key = root.identity().digest();
                    let carrier = if let Some(&at) = carriers.get(&key) {
                        at
                    } else {
                        let at = self.try_block(40, None, 0, None)?;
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
                        carriers.insert(key, at);
                        at
                    };
                    let bytes = self.m.statics[identity.index()].literal_bytes().unwrap();
                    let at = self.try_block(24 + bytes.len() as u64, None, 0, None)?;
                    let token = FN_BASE + u64::from(function.0);
                    let block = &mut self.mem[split(at).0].bytes;
                    block[..8].copy_from_slice(&token.wrapping_sub(at).to_le_bytes());
                    block[8..16].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
                    block[16..24].copy_from_slice(&carrier.wrapping_sub(at).to_le_bytes());
                    block[24..].copy_from_slice(bytes);
                    self.mem[split(at).0].fixed = true;
                    by_code.insert(code, at);
                    at
                };
                self.descriptors[function.index()] = at;
            }
        }
        self.carriers
            .push(FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))));
        for shape in &self.m.types {
            let fields: Vec<&hirsel_core_layout::Field> = match &shape.body {
                Shaped::Record(f) => f.iter().collect(),
                Shaped::Variant(c) => c.iter().flat_map(|c| &c.fields).collect(),
            };
            for f in fields {
                collect_arrays(&f.ty, &mut self.arrays);
                collect_carriers(&f.ty, &mut self.carriers);
            }
        }
        self.carrier_regions = self
            .carriers
            .iter()
            .map(|form| {
                hirsel_core_layout::storage::regions(
                    hirsel_core_layout::PhysicalLayout::Native64,
                    &self.m.types,
                    &self.recipes,
                    form,
                )
                .unwrap_or_default()
            })
            .collect();
        self.array_steps = (self.arrays.iter())
            .map(|(e, _)| (self.stride(e), self.at_field(e)))
            .collect();
        Ok(())
    }
}

fn collect_carriers(ty: &FieldTy, out: &mut Vec<FieldTy>) {
    match ty {
        FieldTy::View(inner)
        | FieldTy::Mut(inner)
        | FieldTy::Array(inner, _)
        | FieldTy::Locator(inner) => {
            collect_carriers(inner, out);
        }
        FieldTy::Seq(e) => {
            if !out.contains(ty) {
                out.push(ty.clone());
            }
            collect_carriers(e, out);
        }
        FieldTy::Columns(_) => {
            if !out.contains(ty) {
                out.push(ty.clone());
            }
        }
        FieldTy::Map(k, v) => {
            if !out.contains(ty) {
                out.push(ty.clone());
            }
            collect_carriers(k, out);
            collect_carriers(v, out);
        }
        _ => {}
    }
}

fn collect_arrays(ty: &FieldTy, out: &mut Vec<(FieldTy, u64)>) {
    if let FieldTy::View(inner) | FieldTy::Mut(inner) = ty {
        collect_arrays(inner, out);
    } else if let FieldTy::Array(e, n) = ty {
        if !out.iter().any(|(x, k)| x == &**e && k == n) {
            out.push(((**e).clone(), *n));
        }
        collect_arrays(e, out);
    }
}
