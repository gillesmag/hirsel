use super::*;

#[inline]
fn hash_sig_key(sig: &Signature, abi: &scalar_abi::SignatureAbi) -> u64 {
    use std::hash::BuildHasher;
    rustc_hash::FxBuildHasher.hash_one((sig, abi))
}

#[inline]
pub(super) fn hash_instance_parts(
    definition: &DefPath,
    arguments: &[TypeId],
    dictionaries: &[String],
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    definition.hash(&mut h);
    arguments.hash(&mut h);
    dictionaries.hash(&mut h);
    h.finish()
}

#[inline]
fn normalize_abi(sig: &Signature, abi: scalar_abi::SignatureAbi) -> scalar_abi::SignatureAbi {
    let has_declared = sig.dest.is_some()
        || sig.params.iter().any(|p| {
            matches!(
                p,
                Param::Address {
                    place: PlaceTy::Declared(_),
                    ..
                }
            )
        });
    if !has_declared {
        scalar_abi::SignatureAbi::default()
    } else {
        abi
    }
}

/// Source conventions survive physical sealing. Generated fixed-ABI glue has the
/// same source and physical convention, recorded unchanged here.
#[derive(Default)]
pub(crate) struct SourceSignatures {
    functions: Vec<Option<SigId>>,
    pub(crate) signatures: hashbrown::HashTable<(u64, SigId)>,
    pub(crate) conventions: Vec<scalar_abi::SignatureAbi>,
}

impl SourceSignatures {
    pub(crate) fn clear(&mut self) {
        self.functions.clear();
        self.signatures.clear();
        self.conventions.clear();
    }
    pub(crate) fn truncate(&mut self, sig_mark: usize) {
        self.conventions.truncate(sig_mark);
        self.signatures.retain(|&mut (_, id)| id.index() < sig_mark);
    }
    pub(super) fn get(&self, function: FuncId) -> Option<SigId> {
        self.functions.get(function.index()).copied().flatten()
    }
    pub(super) fn remember(&mut self, function: FuncId, signature: SigId) {
        self.functions
            .resize(self.functions.len().max(function.index() + 1), None);
        self.functions[function.index()] = Some(signature);
    }
    pub(crate) fn find(
        &self,
        signatures: &[Signature],
        sig: &Signature,
        abi: &scalar_abi::SignatureAbi,
    ) -> Option<SigId> {
        let abi = normalize_abi(sig, abi.clone());
        self.find_hashed(signatures, sig, &abi, hash_sig_key(sig, &abi))
    }
    fn find_hashed(
        &self,
        signatures: &[Signature],
        sig: &Signature,
        abi: &scalar_abi::SignatureAbi,
        hash: u64,
    ) -> Option<SigId> {
        self.signatures
            .find(hash, |&(h, id)| {
                h == hash && signatures[id.index()] == *sig && self.conventions[id.index()] == *abi
            })
            .map(|&(_, id)| id)
    }
    fn insert_hashed(&mut self, id: SigId, hash: u64, abi: scalar_abi::SignatureAbi) {
        if self.conventions.len() < id.index() {
            self.conventions
                .resize(id.index(), scalar_abi::SignatureAbi::default());
        }
        if self.conventions.len() == id.index() {
            self.conventions.push(abi);
        } else {
            self.conventions[id.index()] = abi;
        }
        self.signatures.insert_unique(hash, (hash, id), |&(h, _)| h);
    }
    pub(crate) fn intern(
        &mut self,
        signatures: &mut Vec<Signature>,
        sig: Signature,
        abi: scalar_abi::SignatureAbi,
    ) -> SigId {
        let abi = normalize_abi(&sig, abi);
        let hash = hash_sig_key(&sig, &abi);
        if let Some(id) = self.find_hashed(signatures, &sig, &abi, hash) {
            return id;
        }
        let id = SigId(signatures.len() as u32);
        signatures.push(sig);
        self.insert_hashed(id, hash, abi);
        id
    }
}

impl Emitter {
    /// Convert every concrete signature to its rows' carriage at the boundary (FORM
    /// #78), once all of a module's bodies are emitted: before the module is published
    /// or its instances are filled.
    pub fn seal(&mut self) {
        scalar_abi::seal(
            &mut self.module,
            &self.source_signatures.conventions,
            &self.generic_rows,
            &self.generic_names,
        );
        if self.generic_rows.is_empty() {
            self.module.intern();
        }
    }
    pub(super) fn sig(&mut self, s: Signature) -> SigId {
        self.sig_abi(s, scalar_abi::SignatureAbi::default())
    }
    pub(super) fn sig_abi(&mut self, s: Signature, abi: scalar_abi::SignatureAbi) -> SigId {
        self.source_signatures
            .intern(&mut self.module.signatures, s, abi)
    }
    /// A source body is emitted in this convention; `seal` alone converts it.
    pub fn source_signature(&self, function: FuncId) -> SigId {
        self.source_signatures
            .get(function)
            .expect("a source-emission function has its source signature")
    }
    pub(super) fn install_source_signature(&mut self, function: FuncId, signature: SigId) {
        self.source_signatures.remember(function, signature);
        self.module.functions[function.index()].signature = signature;
    }
    fn reset_tables(&mut self) {
        self.editor_types = None;
        self.funcs.clear();
        self.callable_adapters.clear();
        #[cfg(test)]
        {
            self.callable_signature_builds = 0;
        }
        self.source_signatures.clear();
        self.code_param_sigs.clear();
        self.pointees.clear();
        self.generic_rows.clear();
        self.items.clear();
        self.rows.clear();
        self.types.clear();
        self.program_type_rows.clear();
        self.recipes.clear();
        self.recipe_scratch.clear();
        self.layout_error = None;
        self.generic_names.clear();
        self.generic_codecs.clear();
        self.generic_key_codecs.clear();
        self.generic_calls.clear();
        self.allow_codec_recipes = false;
        self.allow_key_codec_recipes = false;
        self.runs.clear();
        self.statics.clear();
        self.constant_statics.clear();
        self.computed_statics.clear();
    }

    /// Take the emitted module and reset all per-body tables while retaining
    /// backing allocations for the next body on this worker thread.
    pub fn take_module_and_reset(&mut self) -> Module {
        let module = std::mem::take(&mut self.module);
        self.reset_tables();
        module
    }

    /// Clear the emitted module and all per-body tables while keeping all
    /// `Module` and `Body` backing allocations for the next body on this worker thread.
    pub fn clear_module_and_reset(&mut self) {
        if let Some(body) = self.module.clear_keep_capacity()
            && self
                .recycled_body
                .as_ref()
                .is_none_or(|old| body.insts.capacity() > old.insts.capacity())
        {
            self.recycled_body = Some(body);
        }
        self.reset_tables();
    }
    #[inline]
    pub(super) fn find_func(&self, key: &InstanceKey) -> Option<FuncId> {
        self.find_func_parts(&key.definition, &key.arguments, &key.dictionaries)
    }
    #[inline]
    pub(super) fn find_func_parts(
        &self,
        definition: &DefPath,
        arguments: &[TypeId],
        dictionaries: &[String],
    ) -> Option<FuncId> {
        let hash = hash_instance_parts(definition, arguments, dictionaries);
        self.funcs
            .find(hash, |&(h, f)| {
                if h != hash {
                    return false;
                }
                let k = &self.module.instances[self.module.functions[f.index()].instance.index()];
                k.definition == *definition
                    && k.arguments.as_slice() == arguments
                    && k.dictionaries.as_slice() == dictionaries
            })
            .map(|&(_, f)| f)
    }
    #[inline]
    pub(super) fn insert_func(&mut self, f: FuncId) {
        let k = &self.module.instances[self.module.functions[f.index()].instance.index()];
        let hash = hash_instance_parts(&k.definition, &k.arguments, &k.dictionaries);
        self.funcs.insert_unique(hash, (hash, f), |&(h, _)| h);
    }
}
