use std::collections::BTreeMap;

macro_rules! browser_sources {
    ($($name:literal),* $(,)?) => {
        const SOURCES: &[(&str, &str)] = &[
            $((
                concat!("client/", $name),
                include_str!(concat!("../../../sdk/client/browser-dist/", $name)),
            ),)*
            ("client/http-subscribe.js", include_str!("../../../sdk/client/http-subscribe.js")),
            ("client/http-subscribe.d.ts", include_str!("../../../sdk/client/http-subscribe.d.ts")),
            ("client/protocol/codec.js", include_str!("../../../sdk/client/protocol/codec.js")),
            ("client/protocol/codec.d.ts", include_str!("../../../sdk/client/protocol/codec.d.ts")),
            ("client/protocol/frame.js", include_str!("../../../sdk/client/protocol/frame.js")),
            ("client/protocol/frame.d.ts", include_str!("../../../sdk/client/protocol/frame.d.ts")),
            ("client/protocol/step.js", include_str!("../../../sdk/client/protocol/step.js")),
            ("client/protocol/step.d.ts", include_str!("../../../sdk/client/protocol/step.d.ts")),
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
    "credit.js",
    "credit.d.ts",
    "delivery.js",
    "delivery.d.ts",
    "durable-browser.js",
    "durable-browser.d.ts",
    "event.js",
    "event.d.ts",
    "image.js",
    "image.d.ts",
    "inbox.js",
    "inbox.d.ts",
    "kernel.js",
    "kernel.d.ts",
    "lanes.js",
    "lanes.d.ts",
    "live.js",
    "live.d.ts",
    "memory.js",
    "memory.d.ts",
    "outcome.js",
    "outcome.d.ts",
    "persistence.js",
    "persistence.d.ts",
    "publication.js",
    "publication.d.ts",
    "publication-driver.js",
    "publication-driver.d.ts",
    "recovery-driver.js",
    "recovery-driver.d.ts",
    "room.js",
    "room.d.ts",
    "signals.js",
    "signals.d.ts",
    "state.js",
    "state.d.ts",
    "subscriptions.js",
    "subscriptions.d.ts",
);
pub(super) fn emit(files: &mut BTreeMap<String, String>) {
    files.extend(
        SOURCES
            .iter()
            .map(|&(name, source)| (name.into(), source.into())),
    );
}

/// JavaScript paths the Place starter can serve from its SDK directory.
pub fn browser_module_paths() -> impl Iterator<Item = &'static str> {
    ["codec.js", "entries.js", "place.js", "http.js"]
        .into_iter()
        .chain(
            SOURCES
                .iter()
                .map(|&(name, _)| name)
                .filter(|name| name.ends_with(".js")),
        )
}
