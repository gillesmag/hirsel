use crate::{Error, write_files};
use std::{collections::BTreeMap, fs, io, path::Path};

macro_rules! browser_sources {
    ($($name:literal),* $(,)?) => {
        const SOURCES: &[(&str, &str)] = &[
            $((
                $name,
                include_str!(concat!("../client/dist/", $name)),
            ),)*
            ("http-subscribe.js", include_str!("../client/http-subscribe.js")),
            ("http-subscribe.d.ts", include_str!("../client/http-subscribe.d.ts")),
        ];
    };
}

browser_sources!(
    "bindings.js",
    "bindings.d.ts",
    "browser.js",
    "browser.d.ts",
    "client-api.js",
    "client-api.d.ts",
    "cover.js",
    "cover.d.ts",
    "credit.js",
    "credit.d.ts",
    "deadlines.js",
    "deadlines.d.ts",
    "delivery.js",
    "delivery.d.ts",
    "durable-browser.js",
    "durable-browser.d.ts",
    "event.js",
    "event.d.ts",
    "fifo.js",
    "fifo.d.ts",
    "image.js",
    "image.d.ts",
    "inbox.js",
    "inbox.d.ts",
    "kept.js",
    "kept.d.ts",
    "kernel.js",
    "kernel.d.ts",
    "lanes.js",
    "lanes.d.ts",
    "live.js",
    "live.d.ts",
    "local.js",
    "local.d.ts",
    "local-domain.js",
    "local-domain.d.ts",
    "local-feed.js",
    "local-feed.d.ts",
    "memory.js",
    "memory.d.ts",
    "node.js",
    "node.d.ts",
    "node-kept.js",
    "node-kept.d.ts",
    "outcome.js",
    "outcome.d.ts",
    "persistence.js",
    "persistence.d.ts",
    "publication.js",
    "publication.d.ts",
    "publication-driver.js",
    "publication-driver.d.ts",
    "ordered.js",
    "ordered.d.ts",
    "queues.js",
    "queues.d.ts",
    "recovery-driver.js",
    "recovery-driver.d.ts",
    "room.js",
    "round-trip.js",
    "round-trip.d.ts",
    "room.d.ts",
    "session.js",
    "session.d.ts",
    "signals.js",
    "signals.d.ts",
    "snapshots.js",
    "snapshots.d.ts",
    "state.js",
    "state.d.ts",
    "subscriptions.js",
    "subscriptions.d.ts",
    "tap.js",
    "tap.d.ts",
    "testing.js",
    "testing.d.ts",
);
pub(super) fn manifest(files: &mut BTreeMap<String, String>) -> Result<(), Error> {
    let inventory = module_manifest(files.keys().map(String::as_str))?;
    files.insert("modules.json".into(), inventory);
    Ok(())
}

pub(super) fn module_manifest<'a>(names: impl Iterator<Item = &'a str>) -> Result<String, Error> {
    let mut modules = names
        .filter(|name| name.ends_with(".js") || name.ends_with(".wasm") || *name == "manifest.json")
        .collect::<Vec<_>>();
    modules.push("modules.json");
    Ok(format!("{}\n", serde_json::to_string(&modules)?))
}

pub(super) fn write_client(parent: &Path, format: crate::TsOutput) -> Result<(), Error> {
    let client = parent.join("client");
    let browser = format == crate::TsOutput::BrowserOnly;
    let mut files: BTreeMap<String, String> = SOURCES
        .iter()
        .filter(|(name, _)| {
            !browser
                || !matches!(
                    *name,
                    "node.js" | "node.d.ts" | "node-kept.js" | "node-kept.d.ts"
                )
        })
        .map(|&(name, source)| (name.into(), source.into()))
        .collect();
    for (name, source) in crate::protocol::files(include_bytes!(
        "../../../core/programs/runner/frame-schema.bin"
    ))? {
        if name.ends_with(".js") || name.ends_with(".d.ts") {
            files.insert(format!("protocol/{name}"), source);
        }
    }
    if !browser {
        files.insert("package.json".into(), crate::ESM.into());
    }
    let modules = module_manifest(
        files
            .keys()
            .map(String::as_str)
            .filter(|name| !matches!(*name, "node.js" | "node-kept.js")),
    )?;
    files.insert("modules.json".into(), modules);
    if !client.try_exists()? {
        fs::create_dir_all(parent)?;
        let stage = tempfile::tempdir_in(parent)?;
        write_files(&files, stage.path())?;
        match hirsel_durable_publish::durable_publish(stage.path(), &client) {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    if browser {
        crate::require_browser_output(
            &client,
            &[
                "package.json",
                "node.js",
                "node.d.ts",
                "node-kept.js",
                "node-kept.d.ts",
            ],
        )?;
    }
    for (name, expected) in files {
        let path = client.join(name);
        if path.symlink_metadata().is_ok_and(|meta| meta.is_file())
            && fs::read(&path).is_ok_and(|bytes| bytes == expected.as_bytes())
        {
            continue;
        }
        return Err(format!("shared SDK client does not match this Hirsel toolchain at {}; regenerate all Place SDKs in a fresh directory", path.display()).into());
    }
    // Another publisher may have renamed the client into place without its parent sync yet.
    hirsel_durable_publish::sync_dir(parent)?;
    Ok(())
}
