//! Per-output SDK publication. Each output's writer publishes its complete binding
//! atomically, and each output keeps the release it last published. A set-wide
//! record would hide an output that an earlier partial edit left at another release.
use super::Error;
use hirsel_sdk::Describe;
use serde_json::{Value, json};
use std::path::Path;

/// One declared SDK output.
pub(super) trait Publish {
    fn path(&self) -> &Path;
    /// Replaces the output's complete binding, or leaves the previous one in place.
    fn write(&self, describe: &Describe) -> Result<(), Error>;
}

impl Publish for super::workspace::Output {
    fn path(&self) -> &Path {
        super::workspace::Output::path(self)
    }

    fn write(&self, describe: &Describe) -> Result<(), Error> {
        super::workspace::Output::write(self, describe)
    }
}

/// What a generated binding depends on: the release identity `Describe::read_with_identity`
/// derives, and the executable digest the binding embeds for the client handshake.
#[derive(Clone, PartialEq)]
struct Published {
    identity: [u8; 32],
    digest: Vec<u8>,
}

#[derive(Clone, Default)]
struct State {
    /// The release this output last published.
    published: Option<Published>,
    /// The output's last failure, held until it publishes the active release.
    failure: Option<String>,
}

/// The publication state of a session's SDK outputs, in declaration order.
pub(super) struct Outputs {
    states: Vec<State>,
}

impl Outputs {
    pub(super) fn new(count: usize) -> Self {
        Self {
            states: vec![State::default(); count],
        }
    }

    /// Publishes the release `identity` describes to every output not already holding
    /// it and returns one failure record per output that could not be published.
    pub(super) fn publish<O: Publish>(
        &mut self,
        outputs: &[O],
        identity: [u8; 32],
        describe: &Describe,
    ) -> Vec<Value> {
        assert_eq!(outputs.len(), self.states.len());
        let release = Published {
            identity,
            digest: describe.digest.clone(),
        };
        let mut failures = Vec::new();
        for (output, state) in outputs.iter().zip(&mut self.states) {
            if state.failure.is_none() && state.published.as_ref() == Some(&release) {
                continue;
            }
            match output.write(describe) {
                Ok(()) => {
                    state.published = Some(release.clone());
                    state.failure = None;
                }
                Err(error) => {
                    let error = error.to_string();
                    failures.push(failure(output, &error));
                    state.failure = Some(error);
                }
            }
        }
        failures
    }

    /// Records a failure for every output when the active release has no description.
    pub(super) fn refuse<O: Publish>(&mut self, outputs: &[O], error: &str) -> Vec<Value> {
        for state in &mut self.states {
            state.failure = Some(error.to_owned());
        }
        outputs
            .iter()
            .map(|output| failure(output, error))
            .collect()
    }

    /// Whether every output has published a release at least once.
    pub(super) fn complete(&self) -> bool {
        !self.states.is_empty() && self.states.iter().all(|state| state.published.is_some())
    }

    /// Each output's published release and outstanding failure.
    pub(super) fn status<O: Publish>(&self, outputs: &[O]) -> Value {
        outputs
            .iter()
            .zip(&self.states)
            .map(|(output, state)| {
                let hex = hirsel_core_ids::hex::encode;
                json!({
                    "output": output.path().display().to_string(),
                    "identity": state.published.as_ref().map(|release| hex(&release.identity)),
                    "digest": state.published.as_ref().map(|release| hex(&release.digest)),
                    "failure": state.failure,
                })
            })
            .collect()
    }
}

fn failure(output: &impl Publish, error: &str) -> Value {
    json!({"output": output.path().display().to_string(), "error": error})
}
