use super::refusal_fixes::FixContext;
use super::{Applicability, Fix};
use hirsel_core_resolve::RefusalDetail;
use hirsel_core_syntax::{NodeKind, TokenKind};

impl FixContext<'_> {
    pub(super) fn missing_function_fix(&self) -> Vec<Fix> {
        if !matches!(
            self.refusal.detail.as_deref(),
            Some(RefusalDetail::MissingFunction)
        ) {
            return Vec::new();
        }
        let callee = self.refusal.primary.span;
        let Some(name) = self.slice(callee) else {
            return Vec::new();
        };
        let path = self.enclosing_path(callee);
        let Some(arguments) = path.iter().rev().find_map(|&node| {
            if self.node_kind(node) != NodeKind::Call {
                return None;
            }
            let (head, args) = self.item.tree.children(node).split_first()?;
            (self.node_kind(*head) == NodeKind::Path && self.node_span(*head) == callee)
                .then_some(args)
        }) else {
            return Vec::new();
        };
        let mut generics = Vec::new();
        let mut parameters = Vec::new();
        for (index, &argument) in arguments.iter().enumerate() {
            let mode = match (self.node_kind(argument), self.node_token_text(argument)) {
                (NodeKind::Unary, Some("mut")) => "mut ",
                (NodeKind::Unary, Some("take")) => "take ",
                (
                    NodeKind::BytesArgument | NodeKind::StepsArgument | NodeKind::LabelledArgument,
                    _,
                ) => return Vec::new(),
                _ => "",
            };
            generics.push(format!("T{index}"));
            parameters.push(format!("{mode}arg{index}: T{index}"));
        }
        let generics = if generics.is_empty() {
            String::new()
        } else {
            format!("[{}]", generics.join(", "))
        };
        let stub = format!(
            "\nfn {name}{generics}({}) -> Never {{ fail(\"TODO: implement {name}\") }}\n",
            parameters.join(", ")
        );
        vec![self.fix(
            Applicability::Placeholder,
            vec![self.insert(self.item.range.end - self.base, stub)],
        )]
    }

    pub(super) fn callable_parameter_fixes(&self) -> Vec<Fix> {
        let Some(RefusalDetail::ClosureParameterTypes { annotations }) =
            self.refusal.detail.as_deref()
        else {
            return Vec::new();
        };
        vec![
            self.fix(
                Applicability::Maybe,
                annotations
                    .iter()
                    .map(|(span, ty)| self.edit(*span, ty.clone()))
                    .collect(),
            ),
        ]
    }

    pub(super) fn missing_argument_fix(&self, parameters: &[String]) -> Vec<Fix> {
        let at = self.refusal.primary.span.start;
        let tokens = &self.item.tree.tokens
            [self.item.range.tokens.start as usize..self.item.range.tokens.end as usize];
        let Some(before) = tokens
            .iter()
            .rev()
            .find(|token| token.span.end <= self.base + at && !token.kind.is_trivia())
        else {
            return Vec::new();
        };
        let mut text = if matches!(before.kind, TokenKind::LParen | TokenKind::Comma) {
            String::new()
        } else {
            String::from(", ")
        };
        for (index, parameter) in parameters.iter().enumerate() {
            if index != 0 {
                text.push_str(", ");
            }
            text.push_str(&format!("fail(\"TODO: pass {parameter}\")"));
        }
        vec![self.fix(Applicability::Placeholder, vec![self.insert(at, text)])]
    }
}
