//! Typed `--json` `result` payloads whose field tables `--help --json` publishes.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

hirsel_envelope::payload! {
    /// The `result` of `hirsel add`, `update`, `remove` and their `op decide` once the edit is
    /// planned.
    #[derive(Clone, Debug, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct PackageEdit {
        pub change: String,
        pub plan: Value,
        pub plan_digest: String,
        pub action: String,
        pub intent: Value,
        pub committed: Vec<PathBuf>,
        pub pending: Vec<PathBuf>,
        pub evidence: Value,
        /// The consent card of the registry release `add` resolved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub consent: Option<Value>,
    }
}

hirsel_envelope::payload! {
    /// The `result` of an `add` refused before its edit is planned: the consent card it refused.
    #[derive(Clone, Debug, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct PackageEditRefused {
        pub consent: Value,
    }
}

const _: () = assert!(
    hirsel_envelope::payload::covers(
        <PackageEdit as hirsel_envelope::payload::Payload>::FIELDS,
        <PackageEditRefused as hirsel_envelope::payload::Payload>::FIELDS,
    ),
    "a refused package edit's evidence must be fields of the published PackageEdit payload",
);
