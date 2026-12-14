use super::{Answer, Request, Value, publish};
use crate::remote_access::RecordRemote;
use crate::{CheckProduct, ContentHash, diagnostics::Diagnostic};
use std::{io, path::PathBuf, sync::Arc};

/// Compiler diagnostics used to match a package refusal case. The matcher reads
/// rules, shapes, messages, sites and capability requirements. Interactive
/// lookup suggestions belong to the separate, index-backed command renderer.
pub struct RefusalCaseRecord(Request);

impl RefusalCaseRecord {
    pub fn new<R: RecordRemote + 'static>(cas: PathBuf, remote: Option<Arc<R>>) -> Self {
        Self(Request {
            tuple: b"hirsel.refusal-case-check.v2".to_vec(),
            cas,
            native: None,
            workers: None,
            remote: remote.map(|remote| remote as Arc<dyn RecordRemote>),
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
