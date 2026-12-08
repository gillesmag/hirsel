use super::*;

/// A module fixes contextual constructor candidates. Rows with equal lookup facts
/// in that module have identical canonical bytes across all of its bodies.
#[derive(Default)]
pub(super) struct LookupRows {
    owner: Option<(ModuleId, bool)>,
    encoded:
        rustc_hash::FxHashMap<(LookupScope, Symbol, Namespace, bool), (LookupResult, Range<usize>)>,
    bytes: Vec<u8>,
    body: Vec<u8>,
}

impl Keys {
    /// One part over the body's lookups outside the item: their count, then
    /// each row in resolution order: namespace, scope kind, the scope's module
    /// or package identity, the constructor flag, the symbol's text, then the
    /// result tag and its target. Every variable-length field carries its
    /// length and every tag fixes the fields after it, so the rows need no
    /// framing of their own.
    ///
    /// A lookup in a local, binding or label scope is left out: its result is
    /// a binder of this item or missing, fixed by the item's text, which the
    /// key's body digest hashes, and a binding that shadows a module or
    /// prelude name is fixed by that name's own module or prelude row here.
    pub(super) fn lookups(
        &self,
        index: &NameIndex,
        module: ModuleId,
        resolution: &Resolution,
        cache: &mut LookupRows,
        tests: bool,
    ) -> io::Result<ContentHash> {
        ContentHash::of_parts_stream("hirsel.body-lookups.v4", |parts| {
            let LookupRows {
                owner,
                encoded,
                bytes,
                body,
            } = cache;
            if *owner != Some((module, tests)) {
                encoded.clear();
                bytes.clear();
                *owner = Some((module, tests));
            }
            body.clear();
            body.extend_from_slice(&[0; 8]);
            let mut count = 0u64;
            for r in &resolution.reads {
                if matches!(
                    r.scope,
                    LookupScope::Local(_) | LookupScope::Bind(_) | LookupScope::Label(_)
                ) {
                    continue;
                }
                count += 1;
                let key = (r.scope, r.symbol, r.namespace, r.constructor);
                let entry = encoded.entry(key);
                if let std::collections::hash_map::Entry::Occupied(hit) = &entry
                    && hit.get().0 == r.result
                {
                    body.extend_from_slice(&bytes[hit.get().1.clone()]);
                    continue;
                }
                let (kind, scope) = match r.scope {
                    LookupScope::Module(m) => (0, self.module_identity(index, m)?),
                    LookupScope::Prelude(p) => (1, self.package_identity(index, p)?),
                    LookupScope::Modules(p) => (2, self.package_identity(index, p)?),
                    LookupScope::Children(m) => (3, self.module_identity(index, m)?),
                    LookupScope::Variants(m) => (4, self.module_identity(index, m)?),
                    LookupScope::QualifiedVariants(m) => (5, self.module_identity(index, m)?),
                    _ => unreachable!(
                        "the outer match already handles scopes without module or package keys"
                    ),
                };
                let start = bytes.len();
                bytes.push(match r.namespace {
                    Namespace::Type => 0,
                    Namespace::Value => 1,
                });
                bytes.push(kind);
                bytes.extend_from_slice(&scope.0);
                bytes.push(r.constructor as u8);
                Self::text(index, r.symbol, bytes);
                match r.result {
                    LookupResult::Found(t) => {
                        bytes.push(0);
                        self.target(index, module, t, bytes, tests)?;
                    }
                    LookupResult::Missing => bytes.push(1),
                    LookupResult::Private(d) => {
                        bytes.push(2);
                        self.target(index, module, Target::Definition(d), bytes, tests)?;
                    }
                    LookupResult::Opaque(d) => {
                        bytes.push(3);
                        self.target(index, module, Target::Definition(d), bytes, tests)?;
                    }
                    LookupResult::Shadowed(t) => {
                        bytes.push(4);
                        self.target(index, module, t, bytes, tests)?;
                    }
                    LookupResult::Ambiguous => bytes.push(5),
                }
                let span = start..bytes.len();
                body.extend_from_slice(&bytes[span.clone()]);
                entry.insert_entry((r.result, span));
            }
            body[..8].copy_from_slice(&count.to_le_bytes());
            parts.part_byte_slice(0, body);
            Ok(())
        })
    }
    /// A symbol's interned text with its length.
    fn text(index: &NameIndex, symbol: Symbol, row: &mut Vec<u8>) {
        let text = index.symbols.text(symbol);
        row.extend_from_slice(&(text.len() as u32).to_le_bytes());
        row.extend_from_slice(text.as_bytes());
    }
    /// A lookup target: a tag, then its identity, binder, text or, for a
    /// contextual constructor, its name and its candidates' identities in order.
    fn target(
        &self,
        index: &NameIndex,
        module: ModuleId,
        target: Target,
        row: &mut Vec<u8>,
        tests: bool,
    ) -> io::Result<()> {
        match target {
            Target::Definition(d) => {
                row.push(0);
                row.extend_from_slice(&self.definition_identity(index, d)?.0);
                row.push(u8::from(index.definition_is_foreign(d)));
            }
            Target::Module(m) => {
                row.push(1);
                row.extend_from_slice(&self.module_identity(index, m)?.0);
            }
            Target::Binder(b) => {
                row.push(2);
                row.extend_from_slice(&b.to_le_bytes());
            }
            Target::Builtin(s) => {
                row.push(3);
                Self::text(index, s, row);
            }
            Target::ContextualConstructor {
                name,
                module: qualifier,
            } => {
                if let Some(qualifier) = qualifier {
                    row.push(6);
                    row.extend_from_slice(&self.module_identity(index, qualifier)?.0);
                } else {
                    row.push(4);
                }
                Self::text(index, name, row);
                let candidates = self.constructors(index, module, name, qualifier, tests);
                row.extend_from_slice(&(candidates.len() as u32).to_le_bytes());
                for &d in candidates.iter() {
                    row.extend_from_slice(&self.definition_identity(index, d)?.0);
                }
            }
            Target::Missing => row.push(5),
        }
        Ok(())
    }
}
