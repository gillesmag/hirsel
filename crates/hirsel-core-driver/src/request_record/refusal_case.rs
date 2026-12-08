use super::{Answer, Request, Value, publish};
use crate::{CheckProduct, ContentHash, diagnostics::Diagnostic, remote::Remote};
use std::{io, path::PathBuf, sync::Arc};

/// Compiler diagnostics used to match a package refusal case. The matcher reads
/// rules, shapes, messages, sites and capability requirements. Interactive
/// lookup suggestions belong to the separate, index-backed command renderer.
pub struct RefusalCaseRecord(Request);

impl RefusalCaseRecord {
    pub fn new(cas: PathBuf, remote: Option<Arc<Remote>>) -> Self {
        Self(Request {
            tuple: b"hirsel.refusal-case-check.v1".to_vec(),
            cas,
            native: false,
            workers: None,
            remote,
        })
    }

    pub fn request(&self) -> &Request {
        &self.0
    }

    pub fn publish(
        &self,
        key: ContentHash,
        product: &CheckProduct,
        diagnostics: &[Diagnostic],
    ) -> io::Result<()> {
        if !product.incomplete.is_empty() || !product.resources.is_empty() {
            return Ok(());
        }
        let value = Value::from_answer(Answer {
            product,
            diagnostics,
            incomplete: &[],
            resources: &[],
            reach: None,
            native: None,
        });
        publish(self.0.cas(), self.0.remote(), key, value)
    }
}
