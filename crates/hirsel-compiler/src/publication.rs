use super::*;
use serde::{Deserialize, Serialize};

pub const PUBLICATION_WORKER: &str = "__restore-publication-module";
pub const PUBLICATION_UNSUPPORTED_EXIT: i32 = 2;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PublishRequest {
    pub recipe: ContentHash,
    pub name: String,
    pub address: ContentHash,
    pub signature: ContentHash,
}

impl PublishRequest {
    pub fn module_root(&self) -> ContentHash {
        ContentHash::of_parts(
            "hirsel.publication-entry-module.v1",
            [
                self.recipe.0.as_slice(),
                self.name.as_bytes(),
                self.address.0.as_slice(),
                self.signature.0.as_slice(),
            ],
        )
    }
}

impl Service {
    /// Compile the exact Publish member from a live hold acquired by the caller.
    /// This worker receives only the bundle and the selected row, in private scratch.
    pub fn compile_publication(
        &self,
        request: &PublishRequest,
        bundle: &[u8],
    ) -> Result<Built, Refusal> {
        let mut input = InputBudget(self.caps.input_bytes);
        input.charge(bundle.len())?;
        input.charge(1)?;
        serde_json::to_writer(&mut input, request).map_err(|_| Refusal::Limit(Limit::Input))?;
        let reply = worker::run_module(
            self,
            self.caps.input_bytes - input.0,
            &std::sync::atomic::AtomicBool::new(false),
            PUBLICATION_WORKER,
            self.caps,
            self.caps.diagnostics_bytes,
            |input| {
                serde_json::to_writer(&mut *input, request)?;
                input.write_all(b"\n")?;
                input.write_all(bundle)
            },
        )?;
        if !reply.status.success() {
            let diagnostics = String::from_utf8_lossy(&reply.diagnostics).into_owned();
            let refusal = if reply.status.code() == Some(PUBLICATION_UNSUPPORTED_EXIT) {
                Refusal::Unsupported(diagnostics)
            } else {
                Refusal::ToolRefusal(diagnostics)
            };
            return Err(refusal);
        }
        let bytes = reply.bytes;
        let module = Module::parse(&bytes).map_err(|error| unavailable(format!("{error:?}")))?;
        if module.header.coreir != request.module_root()
            || module.header.policy != 0
            || module.header.abi != hirsel_mod::abi()
        {
            return Err(unavailable(
                "the worker's module is for another publication request",
            ));
        }
        Ok(Built {
            key: module.header.key(),
            digest: hirsel_mod::digest(&bytes),
            bytes,
        })
    }
}
