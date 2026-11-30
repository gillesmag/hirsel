//! Reuse signature lowering at file boundaries. The context digest covers all
//! type and constant headers, function names and visibility, imports and the
//! image. A changed type-interning prefix invalidates later positional TyIds.
use super::*;
use hirsel_core_ids::ContentHash;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub struct SignatureCache {
    context: Option<ContentHash>,
    kinds: Vec<TyKind>,
    files: Vec<File>,
}

struct File {
    syntax: Weak<hirsel_core_syntax::SyntaxFile>,
    digest: ContentHash,
    first: usize,
    types: std::ops::Range<usize>,
    functions: Vec<FnDecl>,
    pending: Vec<Pending>,
}

impl SignatureCache {
    pub(super) fn lower(
        &mut self,
        p: &mut Program<'_>,
        context: ContentHash,
        files: &[ContentHash],
    ) {
        let start = p.types.own_start();
        let clean = p.refusals.is_empty()
            && p.gaps.is_empty()
            && p.resource_refusals.is_empty()
            && p.index.diagnostics.is_empty();
        let good = clean && self.context == Some(context);
        let before = std::mem::take(&mut self.files);
        let mut before = before.into_iter().peekable();
        let mut compared = start;
        let mut prefix = good;
        let mut first = p.fns.base_len();
        while first < p.fns.len() {
            let file = p.fns[first].at.module;
            let mut end = first + 1;
            while end < p.fns.len() && p.fns[end].at.module == file {
                end += 1;
            }
            let digest = files[file as usize];
            let syntax = Arc::downgrade(&p.modules[file as usize].syntax);
            let begin_types = p.types.len();
            if prefix {
                prefix = (compared..begin_types)
                    .all(|i| self.kinds.get(i - start) == Some(p.types.kind(TyId(i as u32))));
                compared = begin_types;
            }
            while before.peek().is_some_and(|row| row.first < first) {
                before.next();
            }
            if prefix
                && before.peek().is_some_and(|row| {
                    row.digest == digest
                        && row.first == first
                        && row.functions.len() == end - first
                        && row.types.start == begin_types
                        && row.syntax.ptr_eq(&syntax)
                })
            {
                let row = before.next().unwrap();
                for i in row.types.clone() {
                    p.types.intern(self.kinds[i - start].clone());
                }
                compared = p.types.len();
                for (i, function) in (first..end).zip(&row.functions) {
                    p.fns[i] = function.clone();
                }
                p.pending.extend_from_slice(&row.pending);
                self.files.push(row);
            } else {
                let pending = p.pending.len();
                let refusals = (p.refusals.len(), p.gaps.len(), p.resource_refusals.len());
                let mut cacheable = true;
                for f in first..end {
                    let at = p.fns[f].at;
                    let item = p.item(at);
                    // A clone hook writes its owner's type. Inline lengths can
                    // evaluate constants while interning types for the signature.
                    if item.tree.node(item.root).kind == NodeKind::CloneHook
                        || item.range.tokens.clone().any(|i| {
                            item.tree.tokens[i as usize].symbol == hirsel_core_syntax::sym::INLINE
                        })
                    {
                        cacheable = false;
                    }
                    p.lower_function_header(f);
                }
                if cacheable
                    && refusals == (p.refusals.len(), p.gaps.len(), p.resource_refusals.len())
                {
                    self.files.push(File {
                        digest,
                        syntax,
                        first,
                        types: begin_types..p.types.len(),
                        functions: (first..end).map(|i| p.fns[i].clone()).collect(),
                        pending: p.pending[pending..].to_vec(),
                    });
                }
            }
            first = end;
        }
        self.context = clean.then_some(context);
        self.kinds = (start..p.types.len())
            .map(|i| p.types.kind(TyId(i as u32)).clone())
            .collect();
    }
}

impl Program<'_> {
    pub(crate) fn lower_headers(
        &mut self,
        cache: Option<(
            &mut SignatureCache,
            hirsel_core_ids::ContentHash,
            &[hirsel_core_ids::ContentHash],
        )>,
    ) {
        for d in self.decls.base_len()..self.decls.len() {
            self.lower_decl(DeclId(d as u32));
        }
        match cache {
            Some((cache, context, files)) => cache.lower(self, context, files),
            None => {
                for f in self.fns.base_len()..self.fns.len() {
                    self.lower_function_header(f);
                }
            }
        }
        self.bind_codec_makers();
    }

    fn lower_function_header(&mut self, f: usize) {
        self.lower_signature(f);
        let item = self.item(self.fns[f].at);
        if item.tree.node(item.root).kind == NodeKind::CloneHook {
            self.clone_hook(f);
        }
    }
}
