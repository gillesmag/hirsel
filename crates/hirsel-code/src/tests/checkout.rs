use super::*;

#[test]
fn resolved_entry_stays_with_its_installation_through_replacement() {
    if !host::slab() {
        return;
    }
    let loader = Loader::new(config()).unwrap();
    let slot = loader.slot::<Leaf>();
    let mut worker = loader.worker();
    let install = |k| {
        let mut module = image(k);
        let second = hirsel_mod::Entry {
            identity: ContentHash([91; 32]),
            ..module.entries[0]
        };
        module.entries.push(second);
        let bytes = module.encode();
        loader.admit_module(&bytes).unwrap();
        loader.image(&bytes, true).unwrap()
    };
    let a = install(10);
    let old = a.resolve::<Leaf>(&IDENTITY).unwrap();
    assert!(matches!(
        a.resolve::<Other>(&IDENTITY),
        Err(Refusal::NoEntry)
    ));
    let original = a
        .code::<Leaf>(&IDENTITY)
        .unwrap()
        .register([old.candidate()])
        .unwrap();
    let first = slot.activate_checkout(0, &original).unwrap();
    drop(original);
    drop(a);
    let b = install(20);
    let new = b.resolve::<Leaf>(&IDENTITY).unwrap();
    let sibling = b.resolve::<Leaf>(&ContentHash([91; 32])).unwrap();
    let code = b.code::<Leaf>(&IDENTITY).unwrap();
    assert!(matches!(
        code.register([new.candidate(), sibling.candidate(), old.candidate()]),
        Err(Refusal::NoEntry)
    ));
    let selected = code
        .register([new.candidate(), sibling.candidate()])
        .unwrap();
    let reversed = code
        .register([sibling.candidate(), new.candidate()])
        .unwrap();
    let (answer, second) = worker
        .dispatch_entry(&first, 0, &old, |entry| {
            let second = slot.activate_checkout(first.version(), &selected).unwrap();
            // SAFETY: the callback owns the original generation through the call.
            (unsafe { entry(1) }, second)
        })
        .unwrap()
        .unwrap();
    assert_eq!(answer, 12);
    assert_eq!(
        worker.dispatch_entry(&first, 0, &old, |_| ()),
        Err(Refusal::NoEntry)
    );
    assert_eq!(
        worker.dispatch_entry(&second, 0, &old, |_| ()),
        Err(Refusal::NoEntry)
    );
    // A second checkout of B can have a different selection or grant binding.
    let bound = reversed
        .rebind([sibling.candidate(), new.candidate()])
        .unwrap();
    let third = slot.activate_checkout(second.version(), &bound).unwrap();
    assert_eq!(
        worker.dispatch_entry(&second, 0, &new, |_| ()),
        Err(Refusal::NoEntry)
    );
    for ordinal in [0, 2] {
        assert_eq!(
            worker.dispatch_entry(&third, ordinal, &new, |_| ()),
            Err(Refusal::NoEntry)
        );
    }
    // SAFETY: the selected leaf belongs to B.
    assert_eq!(
        worker.dispatch_entry(&third, 1, &new, |f| unsafe { f(1) }),
        Ok(Some(22))
    );
    assert_eq!(
        worker.dispatch_registered(&third, 0, |_: Other| unreachable!()),
        Err::<Option<()>, _>(Refusal::NoEntry)
    );
    assert_eq!(
        worker.dispatch_registered(&second, 0, |_: Leaf| unreachable!()),
        Err::<Option<()>, _>(Refusal::NoEntry)
    );
    // A repeated executable can serve two registrations with different bound arguments.
    assert!(matches!(
        reversed.rebind([sibling.candidate(), new.candidate(), old.candidate()]),
        Err(Refusal::NoEntry)
    ));
    let repeated = reversed.rebind([new.candidate(), new.candidate()]).unwrap();
    let fourth = slot.activate_checkout(third.version(), &repeated).unwrap();
    for ordinal in [0, 1] {
        assert_eq!(
            worker.dispatch_entry(&fourth, ordinal, &new, |f| unsafe { f(1) }),
            Ok(Some(22))
        );
    }
    let empty = reversed.rebind([]).unwrap();
    let fifth = slot.activate_checkout(fourth.version(), &empty).unwrap();
    assert_eq!(
        worker.dispatch_registered(&fifth, 0, |_: Leaf| ()),
        Err(Refusal::NoEntry)
    );
    worker.park();
    drop((first, second, third, fourth, fifth, repeated, empty));
    drop((b, code, selected, bound, reversed));
    drop(slot);
    assert_eq!((loader.installed(), loader.retired()), (0, 0));
}

/// A serving pool is shared by Places of several owners, so no pool may run
/// child processes: a Place that takes Exec is served in its own process.
#[test]
fn serving_pool_refuses_a_mask_that_admits_exec() {
    let refused = ServingInstaller::new(Config {
        mask: Mask::of(&[
            Class::Pure,
            Class::Metered,
            Class::Task,
            Class::Provider,
            Class::Exec,
        ]),
        ..config()
    });
    assert_eq!(refused.err(), Some(Refusal::Unsupported));
}

/// A wider host mask must never lend its launch imports to a serving installation.
#[test]
fn serving_mask_applies_before_interning() {
    let installer = ServingInstaller::new(Config {
        mask: Mask::of(&[Class::Launch]),
        ..config()
    })
    .unwrap();
    let row = hirsel_mod::row("hirsel_core_launch_word").unwrap();
    let mut module = image(1);
    module.imports[0] = Import::Row(row);
    let bytes = module.encode();
    let digest = hirsel_mod::digest(&bytes);
    assert_eq!(
        installer.install(&bytes, digest).err(),
        Some(Refusal::Import(row))
    );
    let loader = installer.loader();
    loader.admit_module(&bytes).unwrap();
    let _ordinary = loader.image(&bytes, true).unwrap();
    assert_eq!(
        installer.install(&bytes, digest).err(),
        Some(Refusal::Import(row))
    );
}

#[test]
fn guest_loaders_refuse_private_runner_rows() {
    let installer = ServingInstaller::new(Config {
        mask: Mask::of(&[Class::Pure, Class::Metered, Class::Task, Class::Provider]),
        ..config()
    })
    .unwrap();
    let loader = installer.loader();
    let rows = hirsel_mod::ROWS
        .iter()
        .enumerate()
        .filter(|(i, _)| hirsel_mod::private_runner_row(*i as u32));
    let mut checked = Vec::new();
    for (index, &(symbol, _)) in rows {
        checked.push(symbol);
        let row = index as u32;
        let mut program = image(u64::from(row));
        program.imports[0] = Import::Row(row);
        let key = program.header.key();
        let bytes = program.encode();
        let before = loader.installed();
        let direct = loader.load_entry_raw(&bytes, &IDENTITY, &Leaf::DIGEST, Leaf::WAITS, true);
        let admission = loader.admit_module(&bytes);
        assert_eq!(
            (direct.err(), admission.err()),
            (Some(Refusal::Import(row)), Some(Refusal::Import(row))),
            "{symbol}"
        );
        assert_eq!(loader.installed(), before);
        let digest = hirsel_mod::digest(&bytes);
        assert_eq!(
            installer.install(&bytes, ContentHash([0; 32])).err(),
            Some(Refusal::NotAdmitted)
        );
        assert_eq!(loader.installed(), before);
        let _installed = installer.install(&bytes, digest).unwrap();
        loader.admit(key, digest);
        assert_eq!(
            loader
                .load_by_key(&key, &IDENTITY, &Leaf::DIGEST, Leaf::WAITS, true)
                .err(),
            Some(Refusal::Import(row))
        );
    }
    let mut expected = vec![
        "hirsel_core_adopt_bindings",
        "hirsel_core_class_install_fields",
        "hirsel_core_prepare_fields",
        "hirsel_core_class_install_reply",
        "hirsel_core_front_session",
        "hirsel_core_installed_bindings",
        "hirsel_core_lifecycle_session",
        "hirsel_core_release_bindings",
        "hirsel_core_seat_right",
        "hirsel_core_serving_fields",
        "hirsel_core_startup_scratch",
    ];
    for kind in hirsel_mod::RegistrationKind::ALL {
        expected.extend(kind.operations().iter().map(|op| op.symbol().name()));
    }
    expected.sort_unstable();
    assert_eq!(checked, expected);
}
