use super::{Content, Core, PathTree, Reader, add_files, admit_path, ordered};
use bytes::Bytes;
use std::collections::BTreeMap;

const LIMIT: usize = 64;
pub const ASSET_BYTES: usize = 1 << 20;
pub const ASSET_OVERFLOW: &str = "over the limit of 1048576 asset bytes";

pub(crate) fn asset_count(count: usize) -> Result<(), String> {
    if count > LIMIT {
        return Err(format!("over the limit of {LIMIT} assets"));
    }
    Ok(())
}

pub(crate) fn asset_path(path: &str, minimum: Core) -> Result<&'static str, String> {
    let suffix = [
        ".js", ".mjs", ".wasm", ".css", ".json", ".wgsl", ".woff2", ".png", ".webp", ".bin",
    ]
    .into_iter()
    .find(|suffix| path.ends_with(suffix))
    .ok_or_else(|| format!("bad path {path:?}: does not end in an admitted asset suffix"))?;
    let since = Core::new(0, 6, 0);
    if minimum != Core::LOCAL && minimum < since {
        return Err(format!(
            "min_hirsel: {suffix} assets require Hirsel {since} or later"
        ));
    }
    Ok(suffix)
}

impl Content {
    pub(super) fn check_assets(&self, files: usize) -> Result<(), String> {
        if self.assets.is_empty() {
            return Ok(());
        }
        asset_count(self.assets.len())?;
        add_files(files, self.assets.len())?;
        let mut paths = PathTree::default();
        for path in self.files.keys() {
            paths.insert(path)?;
        }
        for module in self.foreign.values() {
            match &module.code {
                super::ForeignCode::Native { archives, .. } => {
                    for row in archives.values() {
                        paths.insert(&row.path)?;
                    }
                }
                super::ForeignCode::Wasm { module: row, .. } => paths.insert(&row.path)?,
            }
        }
        let mut remaining = ASSET_BYTES;
        for (path, body) in &self.assets {
            admit_path(&mut paths, path, asset_path(path, self.min_hirsel)?)?;
            remaining = remaining.checked_sub(body.len()).ok_or(ASSET_OVERFLOW)?;
        }
        Ok(())
    }
}

pub(super) fn decode(
    input: &mut Reader<'_>,
    bytes: &Bytes,
    paths: &mut PathTree,
    files: usize,
    minimum: Core,
) -> Result<BTreeMap<String, Bytes>, String> {
    let count = input.count()?;
    asset_count(count)?;
    add_files(files, count)?;
    let mut remaining = ASSET_BYTES;
    let mut assets = BTreeMap::new();
    for _ in 0..count {
        let path = input.text()?;
        admit_path(paths, path, asset_path(path, minimum)?)?;
        ordered(
            assets
                .last_key_value()
                .map(|(key, _): (&String, _)| key.as_str()),
            path,
            "assets",
            &path,
        )?;
        let len = input.count()?;
        remaining = remaining.checked_sub(len).ok_or(ASSET_OVERFLOW)?;
        assets.insert(path.to_owned(), bytes.slice_ref(input.raw(len)?));
    }
    Ok(assets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package_workspace::Workspace;
    use std::fs;

    #[test]
    fn library_assets_v7_literal_wire_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        fs::create_dir(base.join("src")).unwrap();
        fs::write(base.join("src/a.hirsel"), "").unwrap();
        let capture = |paths: &[&str]| {
            fs::write(
                base.join("hirsel.hcfg"),
                format!(
                    r#"pkg_v1.Package(
                name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.6.0",
                charge: ChargeV1, sources: [("src/a.hirsel", "a")],
                dependencies: [], assets: Some({paths:?}))"#
                ),
            )
            .unwrap();
            Workspace::discover(base)
                .map(|w| w.unwrap().members.into_values().next().unwrap().content)
        };
        let empty = capture(&[]).unwrap();
        let (root, wire) = empty.inventory().unwrap().encode().unwrap();
        let prefix = b"\x07\0\x06\0\x11fixture.test/demo\x01\0\0\0\x09charge-v1\x80\x80\x80\x08\x80\x80\x80 \x80 \x80\x80\x80\x10\0\x01\x0csrc/a.hirsel\x01\x01a\0\0";
        let frame = |tail: &[u8]| Bytes::from([prefix.as_slice(), tail].concat());
        assert_eq!(wire, frame(&[0]));
        fs::write(base.join("x.js"), "abc").unwrap();
        fs::write(base.join("a.wasm"), [0xff]).unwrap();
        let full = capture(&["x.js", "a.wasm"]).unwrap();
        let (p, bytes) = full.inventory().unwrap().encode().unwrap();
        let expected = frame(b"\x02\x06a.wasm\x01\xff\x04x.js\x03abc");
        assert_eq!(bytes, expected);
        assert_ne!(root, p);
        let decoded = Content::decode_as(&expected, false).unwrap();
        assert_eq!(decoded.assets["a.wasm"].as_ref(), &[0xff]);
        assert_eq!(decoded.files.len(), 1);
        for (tail, reason) in [
            (&b""[..], "truncated"),
            (b"\x80\0", "bad number"),
            (b"\0\0", "trailing bytes"),
            (b"\x01\x04x.js\x01", "truncated"),
            (b"\x02\x04z.js\0\x04a.js\0", "assets out of order"),
            (b"\x01\x08Src/x.js\0", "spell directory"),
            (b"\x01\x06a.html\0", "asset suffix"),
            (b"\x41", "64 assets"),
            (b"\x01\x04a.js\x81\x80\x40", "1048576 asset bytes"),
        ] {
            let error = Content::decode_as(&frame(tail), false).err().unwrap();
            assert!(error.contains(reason), "{tail:?}: {error}");
        }
        for paths in [
            vec![""],
            vec!["../x.js"],
            vec!["x.js", "x.js"],
            vec!["x.js", "X.js"],
            vec!["Src/x.js"],
            vec!["src/a.hirsel/x.js"],
            vec!["x.js/y.js", "x.js"],
            vec!["x.html"],
            vec!["x.svg"],
            vec!["x.xml"],
            vec!["x.pdf"],
            vec!["x.JS"],
        ] {
            let error = capture(&paths).err().unwrap().to_string();
            assert!(!error.contains("does not exist"), "{paths:?}: {error}");
        }
        std::os::unix::fs::symlink("x.js", base.join("link.js")).unwrap();
        assert!(
            capture(&["link.js"])
                .err()
                .unwrap()
                .to_string()
                .contains("regular file")
        );
        let mut bounded = empty;
        for i in 0..64 {
            let suffix = [
                "js", "mjs", "wasm", "css", "json", "wgsl", "woff2", "png", "webp", "bin",
            ][i % 10];
            bounded.assets.insert(
                format!("web/{i}.{suffix}"),
                Bytes::from(vec![i as u8; 16384]),
            );
        }
        let (_, wire) = bounded.inventory().unwrap().encode().unwrap();
        assert_eq!(
            Content::decode_as(&wire.into(), false).unwrap().assets,
            bounded.assets
        );
        bounded.assets.insert("extra.js".into(), Bytes::new());
        assert_eq!(
            bounded.inventory().err().unwrap(),
            "over the limit of 64 assets"
        );
        bounded.assets.remove("extra.js");
        bounded
            .assets
            .insert("web/0.js".into(), vec![0; 16385].into());
        assert_eq!(bounded.inventory().err().unwrap(), ASSET_OVERFLOW);
        fs::write(base.join("big.bin"), vec![0; ASSET_BYTES]).unwrap();
        assert_eq!(
            capture(&["x.js", "big.bin"]).err().unwrap().to_string(),
            ASSET_OVERFLOW
        );
    }
}
