use super::*;

pub(crate) fn assert_declarations(p: &Program<'_>) {
    use std::collections::BTreeSet;
    let declarations: std::collections::BTreeMap<_, _> = p
        .fns
        .iter()
        .filter(|f| f.path.package_is("core", "1") && f.body.is_none())
        .map(|f| {
            (
                (f.path.0.modules[0].as_str(), f.path.0.name.as_str()),
                f.visibility,
            )
        })
        .collect();
    let actual: BTreeSet<_> = declarations.keys().copied().collect();
    for entry in OPERATIONS {
        assert!(matches!(entry.class, "A" | "B" | "C"));
        if entry.private {
            use hirsel_core_resolve::Visibility;
            let key = (entry.module, entry.name);
            let expected = match key {
                ("string", "base64_tail_quad" | "base64_tail_publish")
                | ("ct", "private_buffer")
                | ("int", "work_steps") => Visibility::Package,
                _ => Visibility::Module,
            };
            assert_eq!(
                declarations.get(&key),
                Some(&expected),
                "visibility of {key:?}"
            );
        }
    }
    let recorded: BTreeSet<_> = OPERATIONS.iter().map(|e| (e.module, e.name)).collect();
    assert_eq!(
        recorded.len(),
        OPERATIONS.len(),
        "duplicate core operation binding"
    );
    assert_eq!(
        actual, recorded,
        "assign each bodiless core function to its owning lane"
    );
}

/// CAP-6: a kernel that observes outside its operands (the host, the standard streams,
/// the process arguments) is reached only through an operation with an authority
/// operand: a capability, `Args`, or a core resource made from one (CAP-7). The match
/// has no wildcard, so a new kernel is classified before it can bind.
pub(crate) fn assert_no_ambient_input(p: &Program<'_>) {
    fn ambient(k: Kernel) -> bool {
        match k {
            Kernel::Service(_)
            | Kernel::Stream(_)
            | Kernel::StreamTerminal(_)
            | Kernel::StreamSize(_)
            | Kernel::Host(_)
            | Kernel::ArgsLen
            | Kernel::ArgsGet
            | Kernel::Env(_) => true,
            Kernel::Media(op) => op != HostOp::ScheduleQuicInitial,
            // `shared_receive` opens an empty reactor and reads only sockets
            // added with their ReadHalf (NET-20).
            Kernel::Net(op) => !matches!(op, HostOp::SharedReceive | HostOp::MlKemShared),
            // A virtual provider observes only run state the program made.
            Kernel::Provide(_)
            | Kernel::ReadOnlyDir
            | Kernel::CarrierMove
            | Kernel::CarrierView
            | Kernel::SecretSeal
            | Kernel::SecretRender
            | Kernel::StringShorten
            | Kernel::StringList(_)
            | Kernel::Unique
            | Kernel::FailCauses
            | Kernel::GuestExit
            | Kernel::GuestTrap
            | Kernel::NewOwner(_)
            | Kernel::Share(_)
            | Kernel::TryUnwrap(_)
            | Kernel::WithUnique(_)
            | Kernel::Unbox
            | Kernel::Spawn
            | Kernel::TrySpawn
            | Kernel::CheckCancel
            | Kernel::Cancel
            | Kernel::Widen
            | Kernel::GiveBack
            | Kernel::Join
            | Kernel::TryJoin
            | Kernel::ChannelNew
            | Kernel::SpawnUnit
            | Kernel::SpawnUnitOn
            | Kernel::CoresAvailable
            | Kernel::CoresSplit
            | Kernel::ConnNew
            | Kernel::ConnClient
            | Kernel::SecretShare
            | Kernel::ConnSend
            | Kernel::ConnTrySend
            | Kernel::ConnReceive
            | Kernel::ConnTryReceive
            | Kernel::ConnReceiveUntil
            | Kernel::LatestNew
            | Kernel::LatestHandle
            | Kernel::LatestPublish
            | Kernel::LatestRead
            | Kernel::Posted(_)
            | Kernel::SharedNew
            | Kernel::SharedShare
            | Kernel::ChannelDepth
            | Kernel::ChannelSender
            | Kernel::Send
            | Kernel::TrySend
            | Kernel::ReceiveUntil
            | Kernel::TryReceive
            | Kernel::Receive
            | Kernel::RemainingSteps
            | Kernel::RootLimit
            | Kernel::CodeIdentity
            | Kernel::CodeRevision
            | Kernel::CodeCallable
            | Kernel::CodeDescribe
            | Kernel::CodeTypeText
            | Kernel::Cell(_)
            | Kernel::Flow(_) => false,
        }
    }
    for (f, fd) in p.fns.iter().enumerate() {
        let Some(i) = p.core_operations[f] else {
            continue;
        };
        let Some(entry) = OPERATIONS.get(usize::from(i)) else {
            continue;
        };
        let Lane::Runtime(kernel) = entry.lane else {
            continue;
        };
        if !ambient(kernel) {
            continue;
        }
        let authority = fd.params.iter().any(|param| match p.types.kind(param.ty) {
            TyKind::Adt(d, _) => {
                let decl = &p.decls[d.index()];
                crate::layout::handle(decl)
                    || decl.repr == crate::decls::Repr::Resource
                        && decl.path.package_is("core", "1")
            }
            _ => false,
        });
        assert!(
            authority,
            "CAP-6: {} observes outside its operands without an authority operand",
            fd.path
        );
    }
}
