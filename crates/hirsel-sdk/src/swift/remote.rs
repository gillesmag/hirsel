//! Source-only Swift packages from Describe and the reflected Runner contract.
use super::{Error, codec, upper_camel};
use crate::binding::BindingIr;
use crate::binding::SlotAccess;
use crate::contract::{CLIENT_CONTRACT_DIGEST, ClientSchema, ROW_KEY_TABLE_ID, SUBPROTOCOL};
use crate::{Disclosure, ExportKey, Retention, SlotKind, check_export_keys};
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

// HIRSEL_TAP=1 selects the Tap build: it compiles the recorder hook into HirselLive and adds the
// HirselTap product. The plain build compiles neither (CAP-9).
const KERNEL_MANIFEST: &str = r#"// swift-tools-version: 6.0
import PackageDescription

let tap = Context.environment["HIRSEL_TAP"] == "1"
let tapProducts: [Product] = tap ? [.library(name: "HirselTap", targets: ["HirselTap"])] : []
let tapSettings: [SwiftSetting] = tap ? [.define("HIRSEL_TAP")] : []
let tapTargets: [Target] = tap
    ? [.target(name: "HirselTap", dependencies: ["HirselLive", "HirselCore"], path: "Tap")] : []
let package = Package(
    name: "HirselClient",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [
        .library(name: "HirselCore", targets: ["HirselCore"]),
        .library(name: "HirselLive", targets: ["HirselLive"]),
        .library(name: "HirselObservable", targets: ["HirselObservable"])
    ] + tapProducts,
    targets: [
        .target(name: "HirselCore"),
        .target(name: "HirselLive", dependencies: ["HirselCore"], swiftSettings: tapSettings),
        .target(name: "HirselObservable", dependencies: ["HirselLive", "HirselCore"])
    ] + tapTargets
)
"#;

pub(crate) fn write(ir: &BindingIr<'_>, frame: &[u8], out: &Path) -> Result<(), Error> {
    let name = out.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let module = upper_camel(name);
    if module.is_empty()
        || !module.starts_with(|c: char| c.is_ascii_alphabetic())
        || module.starts_with("Hirsel")
        || module == "Foundation"
    {
        return Err("expected a Swift Place package directory with a distinct module name".into());
    }
    let parent = out
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let manifest = crate::manifest::value(ir);
    let identity = format!(
        "digest: Data({:?}), target: {:?}, allowance: {}",
        ir.digest, ir.target, ir.n_place
    );
    let place = render_place(&manifest, &identity)?;
    let kernel = write_kernel(frame, parent)?;

    let manifest = format!(
        r#"// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "{module}",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [.library(name: "{module}", targets: ["{module}"])],
    dependencies: [.package(path: "../{kernel}")],
    targets: [.target(name: "{module}", dependencies: [.product(name: "HirselCore", package: "{kernel}")])]
)
"#
    );
    let source = format!("Sources/{module}/Place.swift");
    let place_files = BTreeMap::from([
        ("Package.swift", manifest.as_str()),
        (source.as_str(), place.as_str()),
    ]);

    crate::publish::place(out, &place_files, &[])
}

pub(super) fn write_kernel(frame: &[u8], parent: &Path) -> Result<String, Error> {
    let schema = ClientSchema::from_frame(frame)?;
    let mut wire = String::from("import Foundation\n\n");
    codec::client(&mut wire, &schema)?;
    let digest = CLIENT_CONTRACT_DIGEST.map(|digest| hirsel_core_ids::hex::encode(&digest));
    let digest = digest
        .as_ref()
        .map_or_else(|| "nil".into(), |digest| format!("\"{digest}\""));
    writeln!(wire, "public let clientContractDigest: String? = {digest}")?;
    writeln!(wire, "public let subprotocolName = \"{SUBPROTOCOL}\"")?;
    codec::emit(
        &mut wire,
        &json!({"root":[ROW_KEY_TABLE_ID], "definitions":[], "key":true}),
        "RowKeyTableID",
    )?;

    let kernel_files = BTreeMap::from([
        ("Package.swift", KERNEL_MANIFEST),
        ("Sources/HirselCore/Codec.swift", codec::CORE),
        ("Sources/HirselCore/Protocol.swift", wire.as_str()),
        (
            "Sources/HirselCore/Bindings.swift",
            include_str!("remote/Bindings.swift"),
        ),
        (
            "Sources/HirselCore/Playout.swift",
            include_str!("Playout.swift"),
        ),
        (
            "Sources/HirselCore/Kernel.swift",
            include_str!("remote/Kernel.swift"),
        ),
        (
            "Sources/HirselLive/WebSocket.swift",
            include_str!("remote/WebSocket.swift"),
        ),
        (
            "Sources/HirselObservable/Observable.swift",
            include_str!("remote/Observable.swift"),
        ),
        ("Tap/Tap.swift", include_str!("remote/Tap.swift")),
    ]);
    let mut hash = Sha256::new();
    for (name, contents) in &kernel_files {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(Sha256::digest(contents.as_bytes()));
    }
    let kernel = format!(
        "hirsel-client-{}",
        hirsel_core_ids::hex::encode(&hash.finalize())
    );

    crate::publish::kernel(parent, &parent.join(&kernel), &kernel_files)?;
    Ok(kernel)
}

pub(super) fn render_place(manifest: &Value, identity: &str) -> Result<String, Error> {
    let mut swift = String::from("import Foundation\nimport HirselCore\n\n");
    let mut tree = Module::default();
    let entries = codec::array(&manifest["entries"])?;
    // Shared by remote and embedded Swift; the latter reads the EMB-5 projection.
    let keys = entries
        .iter()
        .map(|entry| -> Result<_, Error> {
            let identity = Vec::<u8>::deserialize(&entry["identity"])?;
            let key = ExportKey::deserialize(entry)?;
            if key != ExportKey::from_identity(&identity)? {
                return Err(format!(
                    "Malformed: manifest key {key} does not match its entry identity"
                )
                .into());
            }
            Ok((key, identity))
        })
        .collect::<Result<Vec<_>, _>>()?;
    check_export_keys(
        keys.iter()
            .map(|(key, identity)| (key, identity.as_slice())),
    )?;
    for (i, (entry, (key, _))) in entries.iter().zip(&keys).enumerate() {
        let prefix = format!("Entry{i}");
        let mut module = &mut tree;
        for part in &key.module {
            module = module.children.entry(part).or_default();
        }
        module
            .entries
            .push((&key.name, descriptor(&mut swift, entry, &prefix, i)?));
    }
    writeln!(
        swift,
        "public let placeConfiguration = PlaceConfiguration({identity}, entries: ["
    )?;
    for (i, entry) in entries.iter().enumerate() {
        let recovery =
            match serde_json::from_value::<Option<crate::Recovery>>(entry["recovery"].clone())? {
                Some(recovery) => format!(".{}", recovery.wire_name().to_ascii_lowercase()),
                None => "nil".into(),
            };
        writeln!(
            swift,
            "    EntryValidation(want: Want(identity: Data({:?}), args_fp: {}, result_fp: {}, recovery: {recovery}),",
            serde_json::from_value::<Vec<u8>>(entry["identity"].clone())?,
            codec::text(&entry["args_fp"])?.parse::<u64>()?,
            codec::text(&entry["result_fp"])?.parse::<u64>()?
        )?;
        let prefix = format!("Entry{i}");
        writeln!(
            swift,
            "        arguments: {{ _ = try {prefix}ArgsCodec.decode($0) }}, result: {{ _ = try {prefix}ResultCodec.decode($0) }},"
        )?;
        writeln!(swift, "        slots: [")?;
        for (s, _) in codec::array(&entry["slots"])?.iter().enumerate() {
            writeln!(
                swift,
                "            SlotValidation(key: {{ _ = try {prefix}Slot{s}KeyCodec.decode($0) }}, value: {{ _ = try {prefix}Slot{s}RowCodec.decode($0) }}),"
            )?;
        }
        write!(swift, "        ]")?;
        match codec::text(&entry["kind"])? {
            "granted" => write!(swift, ", kind: .granted")?,
            "query" => write!(swift, ", kind: .query")?,
            "event" => write!(
                swift,
                ", kind: .event, event: {{ _ = try {prefix}PayloadCodec.decode($0) }}"
            )?,
            "room" => write!(
                swift,
                ", kind: .room, state: {{ _ = try {prefix}StateCodec.decode($0) }}, message: {{ _ = try {prefix}MessageCodec.decode($0) }}"
            )?,
            _ => {}
        }
        writeln!(swift, "),")?;
    }
    writeln!(swift, "])\n")?;
    tree.emit(&mut swift, "Place", "")?;
    Ok(swift)
}

fn descriptor(swift: &mut String, entry: &Value, prefix: &str, i: usize) -> Result<String, Error> {
    codec::emit(swift, &entry["args"], &format!("{prefix}Args"))?;
    codec::emit(swift, &entry["result"], &format!("{prefix}Result"))?;
    let mut descriptors = Vec::new();
    let mut handles = String::new();
    for (s, slot) in codec::array(&entry["slots"])?.iter().enumerate() {
        codec::emit(swift, &slot["key"], &format!("{prefix}Slot{s}Key"))?;
        codec::emit(swift, &slot["value"], &format!("{prefix}Slot{s}Row"))?;
        let name = codec::text(&slot["name"])?;
        let kind = SlotKind::deserialize(&slot["kind"])?;
        let disclosure = Disclosure::deserialize(&slot["disclosure"])?;
        descriptors.push(format!(
            "SlotDescriptor(name: {}, kind: .{}, disclosure: .{})",
            json!(name),
            match kind {
                SlotKind::Table => "table",
                SlotKind::Cell => "cell",
                SlotKind::Log => "log",
                SlotKind::Groups => "groups",
                SlotKind::SeqTable => "seqTable",
            },
            disclosure.name()
        ));
        writeln!(
            handles,
            "    public static let {} = QuerySlot<{prefix}Slot{s}Key, {prefix}Slot{s}Row, {}Slot>(index: {s}, name: {})",
            export_identifier(name),
            SlotAccess::of(kind, disclosure).name(),
            json!(name)
        )?;
    }
    if !descriptors.is_empty() {
        writeln!(swift, "public enum {prefix}Slots {{\n{handles}}}\n")?;
    }
    let args = format!("want: placeConfiguration.entries[{i}].want, arguments: {prefix}ArgsCodec");
    let result = format!("{prefix}ResultCodec");
    let query = |args: &str| -> Result<String, Error> {
        let retention = match Option::<Retention>::deserialize(&entry["retention"])? {
            None => return Err("Malformed: query entry lacks its retention".into()),
            Some(Retention::Volatile) => ".volatile".to_owned(),
            Some(Retention::Cached) => ".cached".to_owned(),
            Some(Retention::Pinnable { max_bytes }) => format!(".pinnable(maxBytes: {max_bytes})"),
        };
        Ok(format!(
            "QueryBinding({args}, value: {result}, slots: [{}], retention: {retention})",
            descriptors.join(", ")
        ))
    };
    Ok(match codec::text(&entry["kind"])? {
        "query" => query(&args)?,
        "event" => {
            codec::emit(
                swift,
                &entry["event"]["payload"],
                &format!("{prefix}Payload"),
            )?;
            format!(
                "EventBinding(query: {}, payload: {prefix}PayloadCodec)",
                query(&args)?
            )
        }
        "room" => {
            codec::emit(swift, &entry["room"]["state"], &format!("{prefix}State"))?;
            codec::emit(
                swift,
                &entry["room"]["message"],
                &format!("{prefix}Message"),
            )?;
            format!(
                "RoomBinding(query: {}, state: {prefix}StateCodec, message: {prefix}MessageCodec)",
                query(&args)?
            )
        }
        "granted" | "transact" | "compute" => format!("CallBinding({args}, result: {result})"),
        other => return Err(format!("unknown Place entry kind {other}").into()),
    })
}

fn export_identifier(source: &str) -> String {
    let verbatim = !matches!(
        source,
        "" | "_" | "Self" | "self" | "super" | "Type" | "Protocol"
    ) && !source.as_bytes()[0].is_ascii_digit()
        && source
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_');
    format!("`{}`", crate::stubs::export_ident(source, verbatim))
}

#[derive(Default)]
struct Module<'a> {
    children: BTreeMap<&'a str, Module<'a>>,
    entries: Vec<(&'a str, String)>,
}

impl Module<'_> {
    fn emit(&self, swift: &mut String, name: &str, indent: &str) -> std::fmt::Result {
        writeln!(swift, "{indent}public enum {name} {{")?;
        let inner = format!("{indent}    ");
        writeln!(swift, "{inner}public enum Modules {{")?;
        let member = format!("{inner}    ");
        for (part, child) in &self.children {
            child.emit(swift, &export_identifier(part), &member)?;
        }
        writeln!(swift, "{inner}}}\n{inner}public enum Entries {{")?;
        for (name, expression) in &self.entries {
            writeln!(
                swift,
                "{member}public static let {} = {expression}",
                export_identifier(name)
            )?;
        }
        writeln!(swift, "{inner}}}\n{indent}}}")
    }
}
