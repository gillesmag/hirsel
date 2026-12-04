pub use hirsel_core_ids::launch::GRANT_NAMES;

/// Runtime CAP-4 kind numbers. Args is always supplied by the process constructor, and
/// so is TelemetrySource, which only the Telemetry Unit's entry may declare (CAP-11).
pub fn kind(name: &str) -> Option<u8> {
    GRANT_NAMES
        .iter()
        .position(|kind| *kind == name)
        .map(|i| i as u8)
}

/// The CAP-4 kind of an entry parameter's type path. The Place class grants
/// are declared in core's `places` module; every other grant is in the prelude.
pub fn kind_of_type(ty: &str) -> Option<u8> {
    match ty {
        "core@1/places/Places" => kind("Places"),
        "core@1/places/Seed" => kind("Seed"),
        _ => ty.strip_prefix("core@1/core/").and_then(kind),
    }
}
