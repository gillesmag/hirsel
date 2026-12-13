use super::{COMMANDS, CommandSpec, HELP, ParseError, Positionals};
use std::fmt::Write;

pub fn named(name: &str) -> Result<&'static CommandSpec, String> {
    find(name).ok_or_else(|| ParseError::UnknownCommand(name.to_owned()).into_detail())
}

pub(super) fn find(name: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|command| command.name == name)
}

pub fn default_contract(command: &str) -> hirsel_envelope::ContractMode {
    use super::types::ReadContract;
    use hirsel_envelope::ContractMode;
    match find(command).and_then(|spec| spec.contract) {
        Some(
            ReadContract::Upgrade
            | ReadContract::ToolchainSetup
            | ReadContract::Deploy
            | ReadContract::Decision
            | ReadContract::Restore
            | ReadContract::PackageEdit
            | ReadContract::RegistrySubmit
            | ReadContract::QuotaWrite
            | ReadContract::FleetSubmit,
        ) => ContractMode::Submit,
        Some(
            ReadContract::TapeCapture
            | ReadContract::TapeExport
            | ReadContract::DevStream
            | ReadContract::DevControl
            | ReadContract::Execute
            | ReadContract::Eval
            | ReadContract::Fix
            | ReadContract::Build
            | ReadContract::Test
            | ReadContract::Rehearsal
            | ReadContract::RegistryKeygen
            | ReadContract::DocsDump
            | ReadContract::FrontEdit
            | ReadContract::OperatorRevoke
            | ReadContract::ProductBuild
            | ReadContract::StoreExport
            | ReadContract::StoreCustody
            | ReadContract::CacheWrite
            | ReadContract::FleetDev
            | ReadContract::FleetSim,
        ) => ContractMode::Execute,
        Some(ReadContract::DevWait | ReadContract::DevStop) => ContractMode::Wait,
        Some(ReadContract::Retirement) => ContractMode::Plan,
        _ => ContractMode::Read,
    }
}

pub(super) fn children(
    command: &CommandSpec,
) -> impl Iterator<Item = (&'static str, &'static CommandSpec)> {
    COMMANDS.iter().filter_map(move |child| {
        let suffix = child.name.strip_prefix(command.name)?.strip_prefix(' ')?;
        (!suffix.contains(' ')).then_some((suffix, child))
    })
}

pub(super) fn is_help(name: &str) -> bool {
    HELP.names.contains(&name)
}

pub fn help(command: Option<&CommandSpec>) -> String {
    if let Some(command) = command {
        let mut result = format!(
            "Usage: hirsel {}\n\n{}\n\nOptions:\n",
            command.usage, command.description
        );
        command.schema.write_help(&mut result);
        if command.name == "add" {
            result.push('\n');
            result.push_str(super::ADD_SOURCES);
        }
        if children(command).next().is_some() {
            result.push_str("\nSubcommands:\n");
            for (_, child) in children(command) {
                result.push_str(&format!("  {}\n    {}\n", child.usage, child.description));
            }
        }
        result
    } else {
        let mut result = "Usage: hirsel <command> [options]\n       hirsel --version\n".to_owned();
        let top_level = COMMANDS
            .iter()
            .filter(|command| !command.name.contains(' '));
        for (heading, first_day) in [("First day", true), ("Other commands", false)] {
            writeln!(result, "\n{heading}:").unwrap();
            for command in top_level
                .clone()
                .filter(|command| command.first_day == first_day)
            {
                writeln!(result, "  {:<16} {}", command.name, command.description).unwrap();
            }
        }
        result.push_str("\nUse help <command>, <command> --help, or <command> -h for options.\n");
        result
    }
}

pub(super) fn describe_options<T>(options: &[super::Argument<T>]) -> Vec<serde_json::Value> {
    use super::Kind;
    use serde_json::json;
    options
        .iter()
        .filter_map(|a| {
            let (value, syntax) = match a.kind {
                Kind::OptionalWait(_, None) => (Some("[=DURATION]"), "optional_equals"),
                Kind::OptionalWait(_, Some(_)) => (Some("[=DURATION|erased]"), "optional_equals"),
                Kind::Refuse(_) => return None,
                Kind::OptionalMem(m, _) => (Some(m), "optional_value"),
                Kind::Value(m, _) => (Some(m), "value"),
                _ => (None, "switch"),
            };
            Some(json!({
                "names": a.flag.names,
                "value": value,
                "syntax": syntax,
                "description": a.flag.description,
                "multiplicity": a.multiplicity,
            }))
        })
        .collect()
}

pub fn describe(command: &CommandSpec) -> serde_json::Value {
    use super::types::ReadContract;
    use serde_json::json;
    let mut spec = command.schema.describe();
    spec["name"] = json!(command.name);
    spec["usage"] = json!(command.usage);
    spec["description"] = json!(command.description);
    spec["subcommands"] = json!(children(command).map(|(name, _)| name).collect::<Vec<_>>());
    let json_option = spec["options"].as_array().unwrap().iter().any(|option| {
        option["names"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "--json")
    });
    spec["formats"] = match command.name {
        "lsp" => json!(["lsp"]),
        "config export" | "sdk json" => json!(["json"]),
        _ if json_option => json!(["text", "json"]),
        _ => json!(["text"]),
    };
    if let Some(contract) = command.contract {
        let (target, authority, predicate, receipt) = match contract {
            ReadContract::Deploy | ReadContract::Decision => (
                "host",
                "operator_uid",
                "input owned, decision required, or terminal outcome",
                true,
            ),
            ReadContract::Retirement => (
                "host",
                "operator_uid",
                "exact incarnation held for decision",
                true,
            ),
            ReadContract::Restore => (
                "store",
                "directory grants",
                "exact restore boundary selected",
                true,
            ),
            ReadContract::PackageEdit => (
                "workspace",
                "local",
                "package edit planned, applied, refused or held",
                true,
            ),
            ReadContract::Version => ("none", "local", "installation identity observed", false),
            ReadContract::ToolchainRead => {
                ("toolchain", "local", "effective selection observed", false)
            }
            ReadContract::ToolchainSetup => (
                "toolchain",
                "local",
                "retained toolchain release installed",
                false,
            ),
            ReadContract::Upgrade => (
                "toolchain",
                "local",
                "toolchain release resolved or request refused",
                false,
            ),
            ReadContract::Help => ("none", "local", "command schema read", false),
            ReadContract::Workloads => ("host", "operator_uid", "group page read", false),
            ReadContract::Node => ("host", "operator_uid", "node ledger read", false),
            ReadContract::Workload => ("host_or_dev", "operator_uid", "serving state read", false),
            ReadContract::Lifecycle => (
                "host",
                "operator_uid",
                "page read, interruption or cursor gap",
                false,
            ),
            ReadContract::TelemetryTail => (
                "host",
                "operator_uid",
                "live telemetry ring records observed until page end or interrupt",
                false,
            ),
            ReadContract::DevStream => (
                "dev",
                "operator_uid",
                "edit attempts and session end",
                false,
            ),
            ReadContract::DevControl => ("dev", "operator_uid", "dev control applied", false),
            ReadContract::DevWait => (
                "dev",
                "operator_uid",
                "selected edit completes or is superseded",
                false,
            ),
            ReadContract::DevStop => ("dev", "operator_uid", "session stops", false),
            ReadContract::Rehearsal => ("store", "local", "migration preview completed", false),
            ReadContract::Execute => ("local_or_host_pin", "local", "guest or replay ended", false),
            ReadContract::TapeExport => ("file", "local", "private export written", false),
            ReadContract::TapePrune => ("file", "local", "pruned recording written", false),
            ReadContract::TapeVerify => ("file", "local", "tape consistency verified", false),
            ReadContract::TapeCapture => {
                ("host", "operator_uid", "recording request answered", false)
            }
            ReadContract::Inspect => ("file", "local", "saved plan read", false),
            ReadContract::Operation => ("host", "operator_uid", "catalog row read", true),
            ReadContract::Check => ("workspace", "local", "package checked", false),
            ReadContract::Eval => (
                "workspace",
                "local",
                "expression or module evaluated",
                false,
            ),
            ReadContract::Fix => (
                "workspace",
                "local",
                "fixes applied to a fixed point and package checked",
                false,
            ),
            ReadContract::Build => ("workspace", "local", "package built", false),
            ReadContract::Test => (
                "workspace",
                "local",
                "selected tests run, listed, linked, or explained",
                false,
            ),
            ReadContract::RegistryRead => {
                ("registry", "local", "verified registry state read", false)
            }
            ReadContract::RegistrySubmit => (
                "registry",
                "signer",
                "verified registry entry committed, planned, or refused",
                false,
            ),
            ReadContract::RegistryKeygen => ("file", "local", "ML-DSA-65 owner key written", false),
            ReadContract::Discovery => (
                "installation_or_registry",
                "local",
                "library discovery answered",
                false,
            ),
            ReadContract::DocsRead => (
                "installation",
                "local",
                "verified offline documentation read",
                false,
            ),
            ReadContract::DocsDump => (
                "directory",
                "local",
                "verified offline documentation exported to a fresh directory",
                false,
            ),
            ReadContract::ConfigExport => ("file", "local", "configuration exported", false),
            ReadContract::DataCheck => ("file", "local", "data document checked", false),
            ReadContract::CacheRead => ("store", "local", "cache metadata observed", false),
            ReadContract::CacheWrite => ("store", "local", "verdict recorded", false),
            ReadContract::VendorRead => ("workspace", "local", "vendor cache key observed", false),
            ReadContract::Audit => ("workspace", "local", "package authority audited", false),
            ReadContract::SecretRead => {
                ("host", "operator_uid", "sealed secret status read", false)
            }
            ReadContract::FrontEdit => {
                ("dns", "operator_uid", "front DNS records reconciled", false)
            }
            ReadContract::OperatorKeys => {
                ("host", "operator_uid", "operator key inventory read", false)
            }
            ReadContract::OperatorRevoke => ("host", "operator_uid", "operator key revoked", false),
            ReadContract::QuotaRead => ("host", "operator", "tenant quota and usage read", false),
            ReadContract::QuotaWrite => {
                ("host", "operator", "tenant quota change committed", false)
            }
            ReadContract::ProfQuery => ("file", "local", "profile queried", false),
            ReadContract::CoverageRead => ("file", "local", "coverage report computed", false),
            ReadContract::InspectInterface => {
                ("workspace", "local", "package interface inspected", false)
            }
            ReadContract::ProductBuild => ("store", "local", "compiler product published", false),
            ReadContract::EnvRead => ("toolchain", "local", "compiler environment observed", false),
            ReadContract::ExplainRead => ("none", "local", "rule or guide explained", false),
            ReadContract::SdkSchema => ("workspace", "local", "SDK schema manifest read", false),
            ReadContract::DevTraceStream => (
                "dev",
                "local",
                "dev session traces observed until end or interrupt",
                false,
            ),
            ReadContract::StoreRead => ("store", "local", "store snapshot read", false),
            ReadContract::StoreExport => ("store", "local", "store boundary exported", false),
            ReadContract::StoreCustody => ("store", "local", "custody record written", false),
            ReadContract::FleetDev => (
                "fleet",
                "local",
                "local Fleet dev cluster controlled",
                false,
            ),
            ReadContract::FleetRead => (
                "fleet",
                "operator_uid",
                "Fleet controller state read",
                false,
            ),
            ReadContract::FleetSubmit => (
                "fleet",
                "operator_uid",
                "Fleet controller request acknowledged or settled",
                false,
            ),
            ReadContract::FleetSim => ("none", "local", "Fleet simulation completed", false),
        };
        let mode = match contract {
            ReadContract::Upgrade
            | ReadContract::ToolchainSetup
            | ReadContract::Deploy
            | ReadContract::Decision
            | ReadContract::Restore
            | ReadContract::PackageEdit
            | ReadContract::RegistrySubmit
            | ReadContract::QuotaWrite
            | ReadContract::FleetSubmit => "submit",
            ReadContract::TapeCapture
            | ReadContract::TapeExport
            | ReadContract::DevStream
            | ReadContract::DevControl
            | ReadContract::Execute
            | ReadContract::Eval
            | ReadContract::Fix
            | ReadContract::Build
            | ReadContract::Test
            | ReadContract::Rehearsal
            | ReadContract::RegistryKeygen
            | ReadContract::DocsDump
            | ReadContract::FrontEdit
            | ReadContract::OperatorRevoke
            | ReadContract::ProductBuild
            | ReadContract::StoreExport
            | ReadContract::StoreCustody
            | ReadContract::CacheWrite
            | ReadContract::FleetDev
            | ReadContract::FleetSim => "execute",
            ReadContract::DevWait | ReadContract::DevStop => "wait",
            ReadContract::Retirement => "plan",
            _ => "read",
        };
        let excludes: &[&[&str]] = if command.name == "deploy" {
            &[&["DIR", "--recipe"], &["--source", "--recipe"]]
        } else if matches!(contract, ReadContract::Decision) {
            &[&["--decision", "--approve"]]
        } else if matches!(contract, ReadContract::Upgrade) {
            &[&["--check", "--dry-run"], &["--version", "--channel"]]
        } else {
            &[]
        };
        spec["result"] = json!({"type":"finite", "v":hirsel_envelope::SCHEMA_VERSION, "contract":mode,
            "envelope_ref":"#/$defs/Envelope", "refusal_ref":"#/$defs/Refusal",
            "target_kind":target, "authority":authority, "completion":predicate,
            "receipt":receipt, "credential_bearing":false, "mutually_exclusive":excludes});
        if matches!(contract, ReadContract::Upgrade) {
            spec["result"]["modes"] = json!({"--check":"read","--dry-run":"plan"});
        }
        if matches!(
            contract,
            ReadContract::Deploy | ReadContract::Decision | ReadContract::Operation
        ) {
            spec["result"]["--wait"] = json!({"contract":"wait","completion":"installed, failed, undecided, decision required, deadline or interrupt"});
        }
        if matches!(
            contract,
            ReadContract::Lifecycle
                | ReadContract::TelemetryTail
                | ReadContract::DevStream
                | ReadContract::DevTraceStream
        ) {
            spec["result"]["type"] = json!("ndjson");
            spec["result"]["records"] = json!(["snapshot", "event", "gap", "refusal", "end"]);
            spec["result"]["stream_ref"] = json!("#/$defs/StreamRecord");
            spec["result"]["refusal_ref"] = json!("#/$defs/StreamRefusal");
        }
        if matches!(contract, ReadContract::Workload) {
            spec["result"]["--ready"] = json!({"contract":"wait","completion":"fresh serving proof, known unready or indeterminate"});
        }
        if matches!(contract, ReadContract::TapeExport) {
            let inspect = command.name == "tape inspect";
            spec["result"]["credential_bearing"] = json!(inspect);
            spec["result"]["required"] = if inspect {
                json!(["TAPE", "--include-credentials", "--out"])
            } else {
                json!(["TAPE", "--out"])
            };
        }
        if matches!(contract, ReadContract::Deploy | ReadContract::Restore) {
            spec["result"]["--plan"] =
                json!({"contract":"plan","completion":"held plan","effect":"none"});
        }
        if matches!(contract, ReadContract::Decision) {
            spec["result"]["package_receipt"] = json!({"target_kind":"workspace", "authority":"local",
                "required":["@RECEIPT.json"],"options":["--decision","--json"],"contract":"submit"});
        }
        if matches!(contract, ReadContract::PackageEdit) {
            spec["result"]["--plan"] = json!({"contract":"plan","completion":"exact manifest and lock changes resolved","effect":"none"});
            let mut payload = hirsel_envelope::payload::describe::<super::results::PackageEdit>();
            payload["variants"] = json!([
                "Planned",
                "Applied",
                "Unchanged",
                "AwaitDecision",
                "Declined",
                "Refused",
                "Invalid",
                "Blocked",
                "NeedsFlag"
            ]);
            spec["result"]["payload"] = payload;
        }
        if matches!(contract, ReadContract::RegistrySubmit) {
            spec["result"]["--dry-run"] = json!({"contract":"plan","effect":"none"});
        }
        if matches!(contract, ReadContract::ConfigExport) {
            spec["result"]["required"] = json!(["FILE", "--json"]);
            spec["result"]["wire"] = json!("config");
        }
    } else {
        spec["result"] = match command.name {
            "lsp" => json!({"type":"stream","protocol":"lsp","transport":"stdio"}),
            "host" | "launcher" => json!({"type":"stream","protocol":"process"}),
            "serve" => json!({"type":"stream","protocol":"process", "--stop":{"type":"finite"}}),
            _ if matches!(command.schema.positionals(), Positionals::Namespace) => {
                json!({"type":"help","v":hirsel_envelope::SCHEMA_VERSION})
            }
            _ => json!({"type":"finite"}),
        };
    }
    spec["result"]["exit_codes"] = json!(command.exits.codes());
    if command.exits.forwards() {
        spec["result"]["exit_forwarded"] = json!(true);
    }
    spec
}
