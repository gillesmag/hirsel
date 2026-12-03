//! S1 Runtime Slice laws:
//! 1. `STATE/objects/assemblies` cache lookup before assembling (hit + miss/invalidation).
//! 2. Single-executor compilation (`Packed` -> `hirsel_mod` ONLY, zero ELF; `Dedicated` ->
//!    standalone ELF ONLY, zero `hirsel_mod`).
use super::objects::{AssembledArtifact, Records};
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_ids::ContentHash;
use std::fs;
use std::path::Path;

fn count_entries(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().as_encoded_bytes().starts_with(b".tmp"))
        .count()
}

/// Cache key & artifact-separation law for `AssemblyRecord` + `Records::find_cached`:
/// - Packed records store ONLY under `modules/<id>` + `assemblies/<id>` (zero `images/`).
/// - Dedicated records store ONLY under `images/<digest>` + `assemblies/<id>` (zero `modules/`).
/// - `find_cached` hits ONLY on exact `(recipe, toolchain, link_closure, recording, packed)`
///   AND valid on-disk digest; changing any dimension or corrupting the artifact misses cleanly.
#[test]
fn s1_assembly_cache_key_and_artifact_separation_law() {
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    fs::create_dir_all(&objects).unwrap();
    let records = Records::open(&objects).unwrap();

    let recipe = ContentHash([0x11; 32]);
    let other_recipe = ContentHash([0x12; 32]);
    let toolchain_a = ContentHash([0x21; 32]);
    let toolchain_b = ContentHash([0x22; 32]);
    let link_a = ContentHash([0x31; 32]);
    let link_b = ContentHash([0x32; 32]);

    // 1. Packed record writes ONLY `modules/` + `assemblies/`, zero `images/`.
    let mod_bytes = b"fake-hirsel-mod-payload";
    let packed = AssemblyRecord::new_packed(recipe, toolchain_a, mod_bytes);
    assert!(packed.packed);
    assert!(!packed.recording);
    assert_eq!(packed.link_closure, ContentHash::default());
    assert_eq!(packed.digest, hirsel_mod::digest(mod_bytes));
    let decoded = AssemblyRecord::decode(packed.identity, &packed.encode()).unwrap();
    assert!(decoded.packed);
    assert!(!decoded.recording);
    assert_eq!(decoded.digest, packed.digest);

    records
        .put_assembly(&packed, AssembledArtifact::Packed(mod_bytes))
        .unwrap();
    assert_eq!(count_entries(&objects.join("assemblies")), 1);
    assert_eq!(count_entries(&objects.join("modules")), 1);
    assert_eq!(count_entries(&objects.join("images")), 0);

    // Exact cache hit.
    let hit = records
        .find_cached(recipe, toolchain_a, ContentHash::default(), false, true)
        .unwrap()
        .expect("packed cache must hit on exact key");
    assert_eq!(hit.identity, packed.identity);

    // Every cache-key mismatch must miss cleanly.
    assert!(
        records
            .find_cached(
                other_recipe,
                toolchain_a,
                ContentHash::default(),
                false,
                true
            )
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(recipe, toolchain_b, ContentHash::default(), false, true)
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(recipe, toolchain_a, link_a, false, true)
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(recipe, toolchain_a, ContentHash::default(), true, true)
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(recipe, toolchain_a, ContentHash::default(), false, false)
            .unwrap()
            .is_none()
    );

    // Corrupting the on-disk module must cause `find_cached` to miss cleanly.
    let mod_path = records.module_path(packed.identity);
    let mut perms = fs::metadata(&mod_path).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(0o600);
        fs::set_permissions(&mod_path, perms).unwrap();
    }
    fs::write(&mod_path, b"corrupted-module-bytes").unwrap();
    assert!(
        records
            .find_cached(recipe, toolchain_a, ContentHash::default(), false, true)
            .unwrap()
            .is_none(),
        "corrupted packed module must not hit cache"
    );

    // 2. Dedicated plain vs recording records write ONLY `images/` + `assemblies/`.
    let exe_plain = b"fake-dedicated-elf-plain";
    let exe_rec = b"fake-dedicated-elf-recording";
    let ded_plain = AssemblyRecord::new(recipe, toolchain_a, link_a, exe_plain, false);
    let ded_rec = AssemblyRecord::new(recipe, toolchain_a, link_a, exe_rec, true);
    assert!(!ded_plain.packed && !ded_plain.recording);
    assert!(!ded_rec.packed && ded_rec.recording);
    assert_ne!(ded_plain.identity, ded_rec.identity);

    records
        .put_assembly(&ded_plain, AssembledArtifact::Executable(exe_plain))
        .unwrap();
    records
        .put_assembly(&ded_rec, AssembledArtifact::Executable(exe_rec))
        .unwrap();
    assert_eq!(count_entries(&objects.join("modules")), 1);
    assert_eq!(count_entries(&objects.join("images")), 2);

    assert_eq!(
        records
            .find_cached(recipe, toolchain_a, link_a, false, false)
            .unwrap()
            .unwrap()
            .identity,
        ded_plain.identity
    );
    assert_eq!(
        records
            .find_cached(recipe, toolchain_a, link_a, true, false)
            .unwrap()
            .unwrap()
            .identity,
        ded_rec.identity
    );
    assert!(
        records
            .find_cached(recipe, toolchain_a, link_b, false, false)
            .unwrap()
            .is_none()
    );
}
