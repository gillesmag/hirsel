use super::*;
use hirsel_core_syntax::Diagnostic;

impl Refusal {
    pub fn with_unresolved(
        mut self,
        written: impl Into<String>,
        span: Span,
        scope: NameScope,
    ) -> Self {
        self.unresolved = Some(Box::new(UnresolvedName {
            written: written.into(),
            span,
            scope,
        }));
        self
    }
    /// The declared/written fact and the fact required by the cited rule.
    pub fn with_comparison(
        mut self,
        declared: impl Into<String>,
        required: impl Into<String>,
    ) -> Self {
        self.declared = Some(declared.into());
        self.required = Some(required.into());
        self
    }
    pub fn with_detail(mut self, detail: RefusalDetail) -> Self {
        self.detail = Some(Box::new(detail));
        self
    }
    pub(crate) fn new(rule: &str, primary: Site, message: impl Into<String>) -> Self {
        Self {
            rule: rule.into(),
            primary,
            causal: vec![],
            declared: None,
            required: None,
            message: message.into(),
            unresolved: None,
            detail: None,
            callee: None,
            comparison: None,
        }
    }
    pub fn syntax(module: ModuleId, source: SourceId, diagnostic: &Diagnostic) -> Self {
        Self {
            rule: diagnostic.rule.clone(),
            primary: Site {
                module,
                source: Some(source),
                item: u32::MAX,
                span: diagnostic.primary,
            },
            causal: diagnostic
                .causal
                .iter()
                .map(|&span| Cause {
                    site: Site {
                        module,
                        source: Some(source),
                        item: u32::MAX,
                        span,
                    },
                    role: CausalRole::OpenedHere,
                })
                .collect(),
            declared: diagnostic.declared.clone(),
            required: diagnostic.required.clone(),
            message: diagnostic.message.clone(),
            unresolved: None,
            detail: diagnostic.repair.map(|repair| {
                Box::new(match repair {
                    hirsel_core_syntax::SyntaxRepair::UnparenthesizedSubject => {
                        RefusalDetail::UnparenthesizedSubject
                    }
                })
            }),
            callee: None,
            comparison: None,
        }
    }
}
