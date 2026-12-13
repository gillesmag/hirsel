use super::*;

pub fn symbol(digest: ContentHash) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut name = String::with_capacity(65);
    name.push('h');
    for byte in digest.0 {
        name.push(HEX[(byte >> 4) as usize] as char);
        name.push(HEX[(byte & 15) as usize] as char);
    }
    name
}

pub fn revision_symbol(digest: ContentHash) -> String {
    symbol(digest) + "$revision"
}
#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RevisionRoot {
    Item(Identity),
    Intrinsic(Identity),
}
impl RevisionRoot {
    pub fn identity(&self) -> &Identity {
        match self {
            Self::Item(identity) | Self::Intrinsic(identity) => identity,
        }
    }
}
pub const PACK_CALLABLE_SUFFIX: &str = "$pack_callable";

pub const REVISION_STUB_SUFFIX: &str = "$revision";

impl Module {
    pub fn code_identity(&self, function: FuncId) -> ContentHash {
        self.code_variants
            .get(&function)
            .copied()
            .unwrap_or_else(|| {
                self.identity(self.functions[function.index()].instance)
                    .digest()
            })
    }

    fn described_instance(&self, function: FuncId) -> Option<Identity> {
        let instance = self.functions[function.index()].instance;
        let (source, adapter) = self.instances[instance.index()]
            .definition
            .0
            .name
            .split_once("$callable[")?;
        if adapter == "instance]" || adapter.starts_with("instance:") {
            let mut identity = self.identity(instance);
            identity.definition.item_mut().name = source.to_owned();
            Some(identity)
        } else {
            None
        }
    }

    pub fn descriptor_identity(&self, function: FuncId) -> ContentHash {
        self.described_instance(function).map_or_else(
            || self.code_identity(function),
            |identity| identity.digest(),
        )
    }

    pub fn descriptor_symbol(&self, function: FuncId, function_symbol: &str) -> String {
        let f = &self.functions[function.index()];
        let name = &self.instances[f.instance.index()].definition.0.name;
        if name
            .split_once("$pack_export")
            .is_some_and(|(_, suffix)| suffix.is_empty() || suffix.starts_with("[instance:"))
        {
            return format!(
                "{}{PACK_CALLABLE_SUFFIX}",
                symbol(self.code_identity(function))
            );
        }
        match self.described_instance(function) {
            Some(identity) => format!("{}$static", identity.symbol()),
            None => format!("{function_symbol}$static"),
        }
    }

    pub fn spawn_key(&self, spawn: SpawnTypes) -> ContentHash {
        let (x, r) = (
            self.abi_closure_hash(spawn.x),
            self.abi_closure_hash(spawn.r),
        );
        ContentHash::of_parts("hirsel.spawn-entry.v1", [&x.0[..], &r.0[..]])
    }

    pub fn revision_root(&self, function: FuncId) -> RevisionRoot {
        if let Some(root) = self.descriptor_revisions.get(&function) {
            return root.clone();
        }
        if let Some(root) = self.described_instance(function) {
            return if crate::is_versioned_builtin(&root.definition) {
                RevisionRoot::Intrinsic(root)
            } else {
                RevisionRoot::Item(root)
            };
        }
        let f = &self.functions[function.index()];
        let mut identity = self.identity(f.instance);
        if let Some(source) = identity
            .definition
            .0
            .name
            .strip_suffix(REVISION_STUB_SUFFIX)
        {
            let source = source.to_owned();
            identity.definition.item_mut().name = source;
            return RevisionRoot::Item(identity);
        }
        let Some((source, _)) = identity
            .definition
            .0
            .name
            .split_once("$callable[")
            .or_else(|| identity.definition.0.name.split_once("$pack_export"))
        else {
            return RevisionRoot::Item(identity);
        };
        let mut item = identity.definition.clone();
        item.item_mut().name = source.to_owned();
        let callee = f
            .body
            .iter()
            .flat_map(|b| &b.calls)
            .find_map(|c| match c.callee {
                Callee::Direct(g) => {
                    let callee = self.identity(self.functions[g.index()].instance);
                    (callee.definition == item).then_some(callee)
                }
                _ => None,
            });
        match callee {
            Some(callee) => RevisionRoot::Item(callee),
            None => RevisionRoot::Intrinsic(Identity::plain(item)),
        }
    }
}
pub fn intrinsic_revision(root: &Identity) -> ContentHash {
    crate::code_revision(
        crate::builtin_address(root)
            .unwrap_or_else(|| panic!("intrinsic {} has no semantics number", root.definition)),
    )
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SpawnTypes {
    pub x: TypeId,
    pub r: TypeId,
}

pub fn spawn_entry_symbol(key: ContentHash) -> String {
    symbol(key) + "$spawn_entry"
}
pub fn spawnable_symbol(descriptor: &str, key: ContentHash) -> String {
    format!("{descriptor}$spawnable${}", symbol(key))
}
pub fn spawnable_parts(name: &str) -> Option<(&str, String)> {
    let (descriptor, key) = name.split_once("$spawnable$")?;
    Some((descriptor, key.to_owned() + "$spawn_entry"))
}
