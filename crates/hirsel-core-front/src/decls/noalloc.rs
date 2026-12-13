use super::*;

impl FnDecl {
    pub(crate) fn marks(&self) -> Marks {
        Marks {
            waits: self.waits,
            noalloc: self.noalloc,
        }
    }
}

impl Program<'_> {
    pub(super) fn finalizer_noalloc(&mut self, at: ItemRef, d: NodeId, grant: u64) -> bool {
        let item = self.item(at);
        let word = item
            .tree
            .children(d)
            .iter()
            .copied()
            .find(|&c| item.tree.node(c).kind == NodeKind::Noalloc);
        if let Some(word) = word
            && grant > 0
        {
            self.refusals.push(refusal(
                "MEM-27",
                self.site(at, word),
                "a `noalloc` finalizer never admits, so its type declares no grant",
            ));
        }
        word.is_some()
    }
}

pub(crate) fn noalloc_drop(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
    params: &[u16],
) -> u16 {
    fn holds(decls: &crate::Rows<TypeDecl>, t: &impl TyRead, ty: TyId, params: &[u16]) -> bool {
        match t.kind(ty) {
            TyKind::Param(i) => {
                params.get(*i as usize).copied().unwrap_or(0)
                    & (NOALLOC_DROP | PLAIN | SHAREABLE | INERT | CODEC)
                    != 0
            }
            TyKind::Tuple(xs) => xs.iter().all(|&x| holds(decls, t, x, params)),
            TyKind::Anchored(x, _) | TyKind::Array(x, _) => holds(decls, t, *x, params),
            TyKind::Adt(d, xs) => {
                let summary = &decls[d.index()].summary;
                !summary.drop_admits
                    && xs.iter().enumerate().all(|(i, &x)| {
                        !summary.holds_params.contains(i) || holds(decls, t, x, params)
                    })
            }
            _ => true,
        }
    }
    if holds(decls, t, ty, params) {
        NOALLOC_DROP
    } else {
        0
    }
}
