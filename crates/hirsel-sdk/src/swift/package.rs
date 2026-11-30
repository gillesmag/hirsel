use super::{Error, Slice, entries, upper_camel};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::PathBuf;

pub struct Package {
    pub bundle: String,
    pub archive: String,
    pub files: Vec<(PathBuf, String)>,
}

pub fn generate(name: &str, projection: &[u8], slices: &[Slice]) -> Result<Package, Error> {
    let mut module = upper_camel(name);
    if !module.starts_with(|c: char| c.is_ascii_alphabetic()) {
        module.insert_str(0, "Hirsel");
    }
    let core = format!("{module}Core");
    let bundle = format!("{core}.xcframework");
    let archive = format!("lib{name}.a");
    let (codec, entries) = entries::render(projection, slices)?;
    let source = PathBuf::from("Sources").join(&module);
    let tests = PathBuf::from("Tests").join(format!("{module}Tests"));
    let xcframework = PathBuf::from(&bundle);
    let mut files = vec![
        (
            "Package.swift".into(),
            package(&module, &core, &bundle, slices),
        ),
        (source.join("Codec.swift"), codec),
        (
            source.join("Playout.swift"),
            include_str!("Playout.swift").into(),
        ),
        (
            source.join("EmbedRoomPlayback.swift"),
            include_str!("EmbedRoomPlayback.swift").into(),
        ),
        (
            source.join("Entries.swift"),
            format!("import {core}\n{entries}\nlet embedPackage = {name:?}\n"),
        ),
        (
            source.join("Runtime.swift"),
            format!(
                "import {core}\nprivate let progressReserve: UInt64 = {}\nprivate let progressTerms = \"{} + {} + {}\"\n{}",
                hirsel_core_ids::embed::PROGRESS_RESERVE,
                hirsel_core_ids::embed::DEFAULT_MAX_FRAME,
                hirsel_core_ids::embed::FRAME_HEADER_BYTES,
                hirsel_core_ids::embed::TERMINAL_RESERVE,
                include_str!("Runtime.swift")
            ),
        ),
        (xcframework.join("Info.plist"), plist(&archive, slices)),
    ];
    for (file, body) in [
        ("CodecVectors.swift", include_str!("CodecVectors.swift")),
        (
            "CancellationRaces.swift",
            include_str!("CancellationRaces.swift"),
        ),
    ] {
        files.push((
            tests.join(file),
            format!("import {core}\n@testable import {module}\n{body}"),
        ));
    }
    for slice in slices {
        let headers = xcframework
            .join(slice.apple.xcframework_slice)
            .join("Headers");
        files.push((
            headers.join("module.modulemap"),
            format!(
                "module {core} {{\n    header \"hirsel_embed.h\"\n    header \"hirsel_product.h\"\n    link framework \"CoreFoundation\"\n    link framework \"Security\"\n    export *\n}}\n"
            ),
        ));
    }
    Ok(Package {
        bundle,
        archive,
        files,
    })
}

fn package(module: &str, core: &str, bundle: &str, slices: &[Slice]) -> String {
    let platforms = slices
        .iter()
        .map(|s| (s.apple.swiftpm_platform, s.apple.floor))
        .collect::<BTreeMap<_, _>>()
        .iter()
        .map(|(platform, floor)| format!(".{platform}(\"{floor}\")"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "{module}",
    platforms: [{platforms}],
    products: [.library(name: "{module}", targets: ["{module}"])],
    targets: [
        .binaryTarget(name: "{core}", path: "{bundle}"),
        .target(name: "{module}", dependencies: ["{core}"]),
        .testTarget(name: "{module}Tests", dependencies: ["{module}", "{core}"]),
    ]
)
"#
    )
}

fn plist(archive: &str, slices: &[Slice]) -> String {
    let mut rows: Vec<_> = slices.iter().map(|slice| slice.apple).collect();
    rows.sort_by_key(|apple| apple.xcframework_slice);
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>AvailableLibraries</key>
    <array>
"#,
    );
    for apple in rows {
        writeln!(
            xml,
            r#"        <dict>
            <key>HeadersPath</key>
            <string>Headers</string>
            <key>LibraryIdentifier</key>
            <string>{}</string>
            <key>LibraryPath</key>
            <string>{archive}</string>
            <key>SupportedArchitectures</key>
            <array>
                <string>arm64</string>
            </array>
            <key>SupportedPlatform</key>
            <string>{}</string>"#,
            apple.xcframework_slice, apple.family
        )
        .unwrap();
        if !apple.llvm_environment.is_empty() {
            writeln!(
                xml,
                "            <key>SupportedPlatformVariant</key>\n            <string>{}</string>",
                apple.llvm_environment
            )
            .unwrap();
        }
        xml.push_str("        </dict>\n");
    }
    xml.push_str(
        r#"    </array>
    <key>CFBundlePackageType</key>
    <string>XFWK</string>
    <key>XCFrameworkFormatVersion</key>
    <string>1.0</string>
</dict>
</plist>
"#,
    );
    xml
}
