//! A live generation's checked binding directory serves a later Start or Stage of
//! the same assembly and recipe; anything else installs cold through the
//! ordinary refusals (PACK-17).
use super::*;
use hirsel_code::{Refusal, ServingInstallation, ServingInstaller};
use hirsel_mod::ServingRecipe;
use std::sync::Arc;

fn same(hit: &ServingInstallation, cold: &ServingInstallation) -> bool {
    Arc::ptr_eq(hit.bindings(), cold.bindings())
        && hit.class_install() == cold.class_install()
        && hit.bindings().activator() == cold.bindings().activator()
}

fn live(
    pool: &ServingInstaller,
    recipe: &ServingRecipe,
    digest: hirsel_core_ids::ContentHash,
) -> Option<ServingInstallation> {
    pool.live_place(recipe, digest).unwrap()
}

/// `images` are distinct assemblies, each with its admitted recipe.
pub(super) fn exercise(images: &[(Vec<u8>, ServingRecipe)]) {
    // A pool of its own: quarantine is permanent for the pool.
    let pool = installer(Mask::PROVIDER);
    let digests: Vec<_> = images
        .iter()
        .map(|(bytes, _)| hirsel_mod::digest(bytes))
        .collect();
    assert!(digests.windows(2).all(|pair| pair[0] != pair[1]));
    let mut held = Vec::new();
    for ((bytes, recipe), &digest) in images.iter().zip(&digests) {
        assert!(
            live(pool, recipe, digest).is_none(),
            "no directory before a cold install"
        );
        held.push(pool.install_place(recipe, bytes, digest).unwrap());
    }
    // Each root of a mixed pool hits only its own directory.
    for (((_, recipe), &digest), cold) in images.iter().zip(&digests).zip(&held) {
        assert!(same(&live(pool, recipe, digest).unwrap(), cold));
    }
    assert!(!Arc::ptr_eq(held[0].bindings(), held[1].bindings()));

    let (bytes, recipe) = &images[0];
    let digest = digests[0];
    // A caller with its own bytes verifies them too. Its temporary installation
    // must not replace the only weak reference to the serving directory.
    let duplicate = pool.install_place(recipe, bytes, digest).unwrap();
    assert!(same(&duplicate, &held[0]));
    drop(duplicate);
    assert!(same(&live(pool, recipe, digest).unwrap(), &held[0]));

    // An edit-density install is the pool's base. A file whose text block
    // disagrees with an entry equal to the base's is not read there: the pool
    // serves the verified image, never the tampered byte.
    let tamper = |bytes: &[u8]| {
        let module = hirsel_mod::Module::parse(bytes).unwrap();
        let text = module.geometry().file().sections[hirsel_mod::SectionId::Text as usize].0;
        let mut tampered = bytes.to_vec();
        tampered[text] ^= 1;
        (module.header.density, tampered)
    };
    let (density, tampered) = tamper(bytes);
    assert_eq!(density, hirsel_mod::Density::Edit);
    assert!(same(
        &pool.install_place(recipe, &tampered, digest).unwrap(),
        &held[0]
    ));
    // A packed install, which no edit relinks, is no base: its tampered block is
    // read and refused while its image is live.
    let (packed, packed_recipe) = &images[1];
    pool.install_place(packed_recipe, packed, digests[1])
        .unwrap();
    let (density, packed_tampered) = tamper(packed);
    assert_eq!(density, hirsel_mod::Density::Packed);
    assert_eq!(
        pool.install_place(packed_recipe, &packed_tampered, digests[1])
            .err(),
        Some(Refusal::NotAdmitted)
    );

    // Another assembly digest or recipe is a miss, and the cold path refuses it.
    let mut unknown = digest;
    unknown.0[0] ^= 1;
    assert!(live(pool, recipe, unknown).is_none());
    assert_eq!(
        pool.install_place(recipe, bytes, unknown).err(),
        Some(Refusal::NotAdmitted)
    );
    let mut stale = recipe.clone();
    stale.schema.0[0] ^= 1;
    assert!(live(pool, &stale, digest).is_none());
    assert_eq!(
        pool.install_place(&stale, bytes, digest).err(),
        Some(Refusal::Mismatch("Store schema"))
    );

    // A burst of Starts shares the one directory; a refused candidate's cleanup
    // drops only its own handle.
    let burst: Vec<_> = std::thread::scope(|scope| {
        let starts: Vec<_> = (0..16)
            .map(|_| scope.spawn(|| live(pool, recipe, digest).unwrap()))
            .collect();
        starts
            .into_iter()
            .map(|start| start.join().unwrap())
            .collect()
    });
    assert!(burst.iter().all(|hit| same(hit, &held[0])));
    drop(burst);
    assert!(same(&live(pool, recipe, digest).unwrap(), &held[0]));

    // The last pin retires the directory with its generation; the next install
    // is cold and checked again.
    let text = held[0].bindings().activator();
    hirsel_rt_kernel::run_stop::ContainedWorker::scope(|runtime| {
        use hirsel_pack::packed_place::{PackedImage, PackedSlot};
        let image = PackedImage::live(pool, recipe, digest).unwrap().unwrap();
        let slot = PackedSlot::new(pool.loader());
        let staged = slot.stage(runtime, 0, &image, 64 << 20, 262144).unwrap();
        drop(image);
        drop(held.remove(0));
        assert!(live(pool, recipe, digest).is_some(), "staged pin");
        let published = staged.publish(runtime).unwrap();
        assert!(live(pool, recipe, digest).is_some(), "published pin");
        published.retire(runtime).unwrap();
    })
    .unwrap();
    pool.loader().reclaim().unwrap();
    assert!(
        pool.loader().resolve(text).is_none(),
        "a retired directory kept its image"
    );
    assert!(live(pool, recipe, digest).is_none());
    let again = pool.install_place(recipe, bytes, digest).unwrap();
    assert!(same(&live(pool, recipe, digest).unwrap(), &again));

    // Quarantine after the first install refuses the hit, not a fresh read.
    // The live install of a quarantined digest is no base, so a tampered block
    // is read and refused.
    pool.loader().quarantine(digest);
    assert_eq!(
        pool.install_place(recipe, &tampered, digest).err(),
        Some(Refusal::NotAdmitted)
    );
    assert_eq!(
        pool.live_place(recipe, digest).err(),
        Some(Refusal::Quarantined)
    );
    assert_eq!(
        pool.install_place(recipe, bytes, digest).err(),
        Some(Refusal::Quarantined)
    );
}

#[test]
fn prestage_reuses_only_live_routes_at_the_same_allowance() {
    crate::host_pool::in_child(
        "mixed_place::live_directory::prestage_reuses_only_live_routes_at_the_same_allowance",
        || hirsel_rt_kernel::units::HostPool::scope(2, 128 << 20, |_| check_prestage()).unwrap(),
    );
}

fn check_prestage() {
    use hirsel_pack::packed_place::{PackedImage, PackedSlot};
    let _alone = alone();
    let place = input("HIRSEL_MIXED_CRANELIFT_PLACE");
    let (bytes, recipe, _) = read_place(
        &place.join("place.mod"),
        &place.join("release"),
        &std::fs::read(place.join("place.json")).unwrap(),
        &input("HIRSEL_PREPARED_INSTALL"),
    );
    let recipe = &recipe;
    let digest = hirsel_mod::digest(&bytes);
    let pool = installer(Mask::PROVIDER);
    hirsel_rt_kernel::run_stop::ContainedWorker::scope(|runtime| {
        let image = PackedImage::open(pool, recipe, &bytes, digest).unwrap();
        let published = PackedSlot::new(pool.loader())
            .stage(runtime, 0, &image, 64 << 20, 262144)
            .unwrap()
            .publish(runtime)
            .unwrap();
        drop(image);
        let prepared = published.prepared_routes();
        let mut next = PackedImage::live(pool, recipe, digest).unwrap().unwrap();
        next.prestage(&prepared, 262144, 64 << 20);
        let second = PackedSlot::new(pool.loader())
            .stage(runtime, 0, &next, 64 << 20, 262144)
            .unwrap()
            .publish(runtime)
            .unwrap();
        assert!(!published.entries().is_empty());
        assert!(std::ptr::eq(published.entries(), second.entries()));
        assert!(!std::ptr::eq(published.execution(), second.execution()));
        let other = PackedSlot::new(pool.loader())
            .stage(runtime, 0, &next, 32 << 20, 262144)
            .unwrap();
        assert!(!std::ptr::eq(published.entries(), other.entries()));
        other.abandon(runtime).unwrap();
        drop(next);
        published.retire(runtime).unwrap();
        second.retire(runtime).unwrap();
        assert!(live(pool, recipe, digest).is_none(), "hint pinned image");
        drop(prepared);
    })
    .unwrap();
}
