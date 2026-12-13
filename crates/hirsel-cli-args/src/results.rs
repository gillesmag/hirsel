use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

hirsel_envelope::payload! {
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub consent: Option<Value>,
    }
}

hirsel_envelope::payload! {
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
