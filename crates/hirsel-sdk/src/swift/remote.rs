//! Source-only Swift packages from Describe and the reflected Runner contract.
use super::{Error, codec, identifier, upper_camel};
use crate::binding::BindingIr;
use crate::contract::{CLIENT_CONTRACT_DIGEST, ClientSchema, ROW_KEY_TABLE_ID, SUBPROTOCOL};
use serde_json::Value;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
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

    fs::create_dir_all(parent)?;
    publish(parent, &parent.join(&kernel), &kernel_files)?;
    Ok(kernel)
}

fn publish(parent: &Path, out: &Path, files: &BTreeMap<&str, &str>) -> Result<(), Error> {
    let staging = tempfile::tempdir_in(parent)?;
    for (path, contents) in files {
        let path = staging.path().join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, contents)?;
    }
    if let Err(error) = fs::rename(staging.path(), out) {
        // Two Place generations can concurrently publish the same kernel.
        if !files.iter().all(|(path, content)| {
            fs::read(out.join(path)).is_ok_and(|bytes| bytes == content.as_bytes())
        }) {
            return Err(error.into());
        }
    }
    Ok(())
}

pub(super) fn render_place(manifest: &Value, identity: &str) -> Result<String, Error> {
    let mut swift = String::from("import Foundation\nimport HirselCore\n\n");
    let mut tree = Module::default();
    let entries = codec::array(&manifest["entries"])?;
    for (i, entry) in entries.iter().enumerate() {
        let prefix = format!("Entry{i}");
        let name = codec::text(&entry["name"])?;
        let modules = codec::array(&entry["module"])?;
        let mut module = &mut tree;
        for part in modules {
            module = module.children.entry(codec::text(part)?).or_default();
        }
        module
            .entries
            .push((name, descriptor(&mut swift, entry, &prefix, i)?));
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
    for (s, slot) in codec::array(&entry["slots"])?.iter().enumerate() {
        codec::emit(swift, &slot["key"], &format!("{prefix}Slot{s}Key"))?;
        codec::emit(swift, &slot["value"], &format!("{prefix}Slot{s}Row"))?;
    }
    let args = format!("want: placeConfiguration.entries[{i}].want, arguments: {prefix}ArgsCodec");
    let result = format!("{prefix}ResultCodec");
    Ok(match codec::text(&entry["kind"])? {
        "query" => format!("QueryBinding({args}, value: {result})"),
        "event" => {
            codec::emit(
                swift,
                &entry["event"]["payload"],
                &format!("{prefix}Payload"),
            )?;
            format!(
                "EventBinding(query: QueryBinding({args}, value: {result}), payload: {prefix}PayloadCodec)"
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
                "RoomBinding(query: QueryBinding({args}, value: {result}), state: {prefix}StateCodec, message: {prefix}MessageCodec)"
            )
        }
        "granted" | "transact" | "compute" => format!("CallBinding({args}, result: {result})"),
        other => return Err(format!("unknown Place entry kind {other}").into()),
    })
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
        for (part, child) in &self.children {
            child.emit(swift, &identifier(part), &inner)?;
        }
        for (name, expression) in &self.entries {
            writeln!(
                swift,
                "{inner}public static let {} = {expression}",
                identifier(name)
            )?;
        }
        writeln!(swift, "{indent}}}")
    }
}
