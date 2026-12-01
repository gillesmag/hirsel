//! SEM-9: `[..]` and `[x; n]` build an `Inline` and nothing else, and no literal
//! builds a `List`. Every refusal between the two forms says how the expected one
//! is written.
use super::*;

const LIST_SPELLING: &str =
    "`[..]` builds an `Inline`; build a `List` with `list.new()` and `list.push`";
const INLINE_SPELLING: &str = "an `Inline` is written `[a, b]` or `[x; n]`";

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// Whether `ty`, or the type it views, is `List[T]` (true) or `Inline[T, n]` (false).
    fn sequence_is_list(&self, ty: TyId) -> Option<bool> {
        let ty = match self.t.kind(ty) {
            TyKind::View(inner) => *inner,
            _ => ty,
        };
        match self.t.kind(ty) {
            TyKind::Array(..) => Some(false),
            TyKind::Adt(d, _) if self.p.core_decl("List") == Some(*d) => Some(true),
            _ => None,
        }
    }

    /// `message`, followed by the expected form's spelling when `found` is one of
    /// the two forms and `expected` is the other.
    pub(super) fn spelled(&self, message: String, found: TyId, expected: TyId) -> String {
        let found = self.sequence_is_list(found);
        let expected = self.sequence_is_list(expected);
        match (found, expected) {
            (Some(false), Some(true)) => format!("{message}: {LIST_SPELLING}"),
            (Some(true), Some(false)) => format!("{message}: {INLINE_SPELLING}"),
            _ => message,
        }
    }

    /// LANG-11 for an argument that determines a type parameter differently from an
    /// earlier argument: the argument's type against the parameter type as the earlier
    /// arguments determined it.
    pub(super) fn refuse_twice(&mut self, e: NodeId, found: TyId, before: TyId, message: &str) {
        let message = self.spelled(message.to_owned(), found, before);
        let (found, before) = (self.shown(found), self.shown(before));
        // The two instantiations are the cause; without them the message names
        // a parameter the reader never wrote.
        let message = format!("{message}: this is `{found}`, determined before as `{before}`");
        self.refuse_compared("LANG-11", e, found, before, message);
    }

    /// A bracket literal is an `Inline` whatever its elements are, so an expected
    /// `List` is refused at the literal, before an element asks for a type the
    /// expectation cannot give it.
    pub(super) fn inline_literal(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        if let Some(w) = want.filter(|w| w.payload == 0)
            && self.sequence_is_list(w.ty) == Some(true)
        {
            let shown = self.shown(w.ty);
            let message = format!("expected `{shown}`, found `Inline`: {LIST_SPELLING}");
            self.refuse_compared("LANG-11", n, "Inline", shown, message);
            return (ERROR, None);
        }
        self.array(n, want)
    }
}
