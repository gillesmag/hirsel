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

/// Source conventions survive physical sealing. Generated fixed-ABI glue has the
/// same source and physical convention, recorded unchanged here.
#[derive(Default)]
pub(super) struct SourceSignatures {
    functions: Vec<Option<SigId>>,
    pub(super) signatures: hashbrown::HashTable<(u64, SigId)>,
    pub(super) conventions: Vec<scalar_abi::SignatureAbi>,
    pub(super) abis: std::collections::BTreeMap<SigId, scalar_abi::SignatureAbi>,
}

impl SourceSignatures {
    pub(super) fn clear(&mut self) {
        self.functions.clear();
        self.signatures.clear();
        self.conventions.clear();
        self.abis.clear();
    }
    pub(super) fn get(&self, function: FuncId) -> Option<SigId> {
        self.functions.get(function.index()).copied().flatten()
    }
    pub(super) fn remember(&mut self, function: FuncId, signature: SigId) {
        self.functions
            .resize(self.functions.len().max(function.index() + 1), None);
        self.functions[function.index()] = Some(signature);
    }
    pub(super) fn find(
        &self,
        module: &Module,
        sig: &Signature,
        abi: &scalar_abi::SignatureAbi,
    ) -> Option<SigId> {
        let hash = hash_sig_key(sig, abi);
        self.signatures
            .find(hash, |&(h, id)| {
                h == hash
                    && module.signatures[id.index()] == *sig
                    && self.conventions[id.index()] == *abi
            })
            .map(|&(_, id)| id)
    }
    pub(super) fn insert_existing(
        &mut self,
        id: SigId,
        sig: &Signature,
        abi: scalar_abi::SignatureAbi,
    ) {
        let hash = hash_sig_key(sig, &abi);
        if abi.result || abi.params.iter().any(|x| *x) {
            self.abis.insert(id, abi.clone());
        }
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
    pub(super) fn intern(
        &mut self,
        module: &mut Module,
        sig: Signature,
        abi: scalar_abi::SignatureAbi,
    ) -> SigId {
        if let Some(id) = self.find(module, &sig, &abi) {
            return id;
        }
        let id = SigId(module.signatures.len() as u32);
        let hash = hash_sig_key(&sig, &abi);
        module.signatures.push(sig);
        if abi.result || abi.params.iter().any(|x| *x) {
            self.abis.insert(id, abi.clone());
        }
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
        id
    }
}

impl Emitter {
    fn reset_tables(&mut self) {
        self.editor_types = None;
        self.funcs.clear();
        self.callable_adapters.clear();
        #[cfg(test)]
        {
            self.callable_signature_builds = 0;
        }
        self.source_signatures.clear();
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
        self.refused = false;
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
