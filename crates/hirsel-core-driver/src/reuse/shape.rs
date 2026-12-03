use super::*;

#[derive(Clone, Copy)]
pub(crate) struct ItemDigest {
    pub(super) end: usize,
    header: ContentHash,
    names: ContentHash,
    pub(super) signature: ContentHash,
    pub(super) source: ContentHash,
}

/// The parse key covers bytes, parse mode and generated codec declarations.
/// These digests use spellings and item-relative offsets, independent of interning.
pub(crate) type FileHeaders = BTreeMap<ContentHash, Arc<[ItemDigest]>>;

/// The framed tokens of the current header. Body identity reads source bytes
/// directly, so bodies need neither framed bytes nor a token offset table.
#[derive(Default)]
pub(super) struct HeaderTokens {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
}

impl HeaderTokens {
    pub(super) fn encode(&mut self, item: Item<'_>, range: Range<u32>) -> ContentHash {
        self.bytes.clear();
        self.offsets.clear();
        for token in &item.tree.tokens[range.start as usize..range.end as usize] {
            self.offsets.push(self.bytes.len());
            if !token.kind.is_trivia() && token.kind != TokenKind::Eof {
                let text =
                    &item.text.as_bytes()[token.span.start as usize..token.span.end as usize];
                self.bytes
                    .extend_from_slice(&(text.len() as u64 + 1).to_le_bytes());
                self.bytes.push(token.kind as u8);
                self.bytes.extend_from_slice(text);
            }
        }
        self.offsets.push(self.bytes.len());
        let domain = if item.range.has_errors {
            "hirsel.header-tokens.syntax-refused.v1"
        } else {
            "hirsel.header-tokens.v2"
        };
        ContentHash::of_parts(domain, [self.bytes.as_slice()])
    }

    pub(super) fn slice(&self, from: usize, to: usize) -> &[u8] {
        &self.bytes[self.offsets[from]..self.offsets[to]]
    }
}

fn item_digests(module: &ModuleInput, need_names: bool) -> Arc<[ItemDigest]> {
    let mut bindings = Vec::new();
    let mut framed = HeaderTokens::default();
    module
        .syntax
        .items()
        .map(|item| {
            let end = header_end(item);
            let tokens = header_tokens(item, end);
            let header = framed.encode(item, tokens.clone());
            // Function parameter and result types never enter the name index.
            // Every other declaration keeps its full header (including clone
            // hooks, constant expressions, variants and generated makers).
            let names = if need_names {
                let root = item.tree.node(item.root);
                match (root.kind, root.token) {
                    (NodeKind::Function, Some(token)) if !item.range.has_errors => {
                        ContentHash::of_parts(
                            "hirsel.function-name.v1",
                            [
                                &[hirsel_core_resolve::Visibility::of_item(item) as u8][..],
                                item.tree.token_text(item.text, token).as_bytes(),
                            ],
                        )
                    }
                    _ => header,
                }
            } else {
                header
            };
            ItemDigest {
                names,
                end,
                header,
                signature: signature_identity(item, tokens, header, &framed, &mut bindings),
                source: body_identity(item),
            }
        })
        .collect()
}

/// The gate's inputs (OPTION-L L2): the environment, and every module's
/// identity and item header digests in order. Both read the manifests and the
/// parse, and a module's path from the index, never a resolution, so the gate
/// decides after the index and before resolve.
pub(crate) struct Shape {
    pub(super) environment: ContentHash,
    items: ContentHash,
    pub(crate) signatures_context: Option<ContentHash>,
    pub(super) modules: Demand<ContentHash>,
    /// Each item's header end and signature digest.
    pub(super) headers: Vec<Arc<[ItemDigest]>>,
}
impl Shape {
    pub(crate) fn new(
        index: &NameIndex,
        modules: &[ModuleInput],
        environment: ContentHash,
        mut cache: Option<(&mut FileHeaders, &[ContentHash])>,
    ) -> io::Result<Self> {
        let identities = Demand::new(index.modules.base_len(), index.modules.len());
        let mut headers = Vec::with_capacity(modules.len());
        let mut next = FileHeaders::new();
        let items = ContentHash::of_parts_stream("hirsel.key-items.v1", |parts| {
            for (file, m) in modules.iter().enumerate() {
                let module = identities.get_or_try_init(m.id.0 as u64, || {
                    Ok(ContentHash::of_parts(
                        "hirsel.key-identity.module.v1",
                        [&encode(&index.module_path(m.id))?[..]],
                    ))
                })?;
                parts.part_byte_slice(0, &module.0);
                let row = if let Some((prior, keys)) = &mut cache {
                    let key = keys[file];
                    let value = prior
                        .remove(&key)
                        .or_else(|| next.get(&key).cloned())
                        .unwrap_or_else(|| item_digests(m, true));
                    next.insert(key, Arc::clone(&value));
                    value
                } else {
                    item_digests(m, false)
                };
                for item in row.iter() {
                    parts.part_byte_slice(1, &item.header.0);
                }
                headers.push(row);
            }
            Ok(())
        })?;
        let signatures_context = if cache.is_some() {
            Some(ContentHash::of_parts_stream(
                "hirsel.dev-signature-inputs.v1",
                |parts| {
                    parts.part_byte_slice(0, &environment.0);
                    for (module, items) in modules.iter().zip(&headers) {
                        let path = index.module_path(module.id);
                        parts.part_byte_slice(
                            1,
                            &encode(&(
                                path,
                                module.id,
                                module.source,
                                index.module_containment(module.id),
                            ))?,
                        );
                        for item in items.iter() {
                            let digest = if index.module_is_foreign(module.id) {
                                item.header
                            } else {
                                item.names
                            };
                            parts.part_byte_slice(2, &digest.0);
                        }
                    }
                    Ok(())
                },
            )?)
        } else {
            None
        };
        if let Some((prior, _)) = cache {
            *prior = next;
        }
        Ok(Self {
            environment,
            items,
            signatures_context,
            modules: identities,
            headers,
        })
    }
    /// The key shape: the environment, every module's item headers in order,
    /// and `request` (entry, image identity, library mode and parse modes).
    /// Two requests with one shape resolve every unchanged item alike and
    /// derive every closure alike, so an unchanged body keeps its key: its
    /// candidate sets, negative, ambiguous and shadowed probes, prelude, and
    /// generic, glue, clone-hook and drop edges all read headers, manifests or
    /// the image, never another item's body.
    pub(crate) fn key(&self, request: &[u8]) -> ContentHash {
        ContentHash::of_parts(
            "hirsel.key-shape.v1",
            [&self.environment.0[..], &self.items.0[..], request],
        )
    }
}
