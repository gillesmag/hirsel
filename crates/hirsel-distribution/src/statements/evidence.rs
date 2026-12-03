use super::{Class, Digest, Failure, Object, Record, Result, require};
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Verdict {
    Passed,
}

/// The signer attests these outcomes for the commit and inventory in this record.
#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Evidence {
    Canary {
        notices: Verdict,
        x86_64_install_run: Digest,
        aarch64_install_run: Digest,
    },
    Pre {
        release_gates: Verdict,
        selected_tests: Verdict,
        workspace_laws: Verdict,
    },
}

// An absent member and an explicit JSON null have different wire meanings.
pub(super) fn read<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Evidence>, D::Error> {
    Object::<Evidence>::deserialize(d).map(|object| Some(object.0))
}

impl Record {
    pub(super) fn validate_evidence(&self) -> Result<()> {
        match (self.schema, self.class, &self.evidence) {
            (
                3,
                Class::Canary,
                Some(Evidence::Canary {
                    x86_64_install_run,
                    aarch64_install_run,
                    ..
                }),
            ) => {
                let witnesses = [
                    ("x86_64-unknown-linux-gnu", x86_64_install_run),
                    ("aarch64-unknown-linux-gnu", aarch64_install_run),
                ];
                require(
                    self.hosts.len() == witnesses.len()
                        && witnesses.iter().all(|(host, digest)| {
                            self.hosts.iter().any(|entry| {
                                entry.host == *host
                                    && entry.sha256 == **digest
                                    && entry.assets.len() == 2
                            })
                        }),
                    "canary install-run witness differs from Linux inventory",
                )
            }
            (3, Class::Pre, Some(Evidence::Pre { .. }))
            | (2, Class::Stable | Class::Nightly, None) => Ok(()),
            _ => Err(Failure::integrity(
                "unsupported record schema or qualification evidence",
            )),
        }
    }
}
