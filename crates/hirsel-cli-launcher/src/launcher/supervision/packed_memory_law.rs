use super::memory_limit;
use hirsel_guard::DEFAULT_LIMIT;

const GIB: u64 = 1 << 30;

include!("packed_order_law.rs");

#[test]
fn a_pack_host_has_room_for_its_places() {
    let host_bytes = 64 * GIB + GIB / 2;
    assert_eq!(memory_limit(None, 2008, host_bytes), 64 * GIB);
    let limit = memory_limit(None, 1000, host_bytes);
    assert_eq!(limit, 35 * GIB);
    let mapped_bytes = 15_455_052 << 10;
    let heap_allowance = 1000 * hirsel_config_schema::launch::PLACE_DEFAULT_BYTES;
    assert!(limit >= DEFAULT_LIMIT + mapped_bytes + heap_allowance);
    assert_eq!(memory_limit(None, 64, 0), 6 * GIB, "the default 64 Places");
    assert_eq!(memory_limit(None, 1000, 0), 35 * GIB, "an unknown host");
}

#[test]
fn a_pack_host_keeps_at_least_a_helpers_limit() {
    assert_eq!(memory_limit(None, 0, 64 * GIB), DEFAULT_LIMIT);
    assert_eq!(memory_limit(None, 1, 64 * GIB), DEFAULT_LIMIT);
    assert_eq!(memory_limit(None, 1000, 2 * GIB), DEFAULT_LIMIT);
    assert_eq!(memory_limit(None, u64::MAX, 0) % GIB, 0);
}

#[test]
fn an_operators_limit_holds() {
    assert_eq!(memory_limit(Some(2 * GIB), 1000, 64 * GIB), 2 * GIB);
    assert_eq!(memory_limit(Some(100 * GIB), 1, 64 * GIB), 100 * GIB);
    assert_eq!(memory_limit(Some(3 << 20), 0, 0), 3 << 20);
}

#[test]
fn serving_process_worker_caps_follow_the_launcher_mode() {
    use super::{WorkspaceSettings, command_with_worker_cap};
    use crate::child_env::{HELPER_DEFAULT_MAX_WORKERS, helper_command, untied_workers};
    use crate::launcher::{bootstrap, dev, ingress, journal, laws, link};
    use hirsel_rt_kernel::units::{UNTIED_WORKERS_ENV, capped_default_workers};
    use std::path::Path;

    let env_override = hirsel_rt_kernel::units::env_untied_workers();
    let expected_cap = env_override.unwrap_or_else(|| {
        capped_default_workers(
            HELPER_DEFAULT_MAX_WORKERS,
            hirsel_rt_kernel::host::sys::allowed_cpu_count(),
        )
    });

    let program = Path::new("/bin/true");
    let mut rig = laws::rig(&[]);
    let cwd = rig.dir.path();
    let supervisor = &mut rig.launcher.supervisor;
    supervisor.supervise_pack_host(program.into(), WorkspaceSettings::DEFAULT, 64, cwd.into());
    let prod = supervisor.pack_config.take().unwrap();
    supervisor
        .supervise_dev_pack_host(program.into(), cwd.into(), cwd, cwd)
        .unwrap();
    let dev_pack = supervisor.pack_config.take().unwrap();
    assert_eq!(prod.default_worker_cap, None);
    assert_eq!(
        dev_pack.default_worker_cap,
        Some(HELPER_DEFAULT_MAX_WORKERS)
    );
    let pack_command = |pack: &super::PackConfig| {
        command_with_worker_cap(
            &pack.program,
            pack.workspace,
            pack.memory_limit,
            pack.default_worker_cap,
        )
    };

    for (name, cmd) in [
        ("pack_host", pack_command(&prod)),
        (
            "platform_main ctl",
            bootstrap::command(program, Some((0, (0, 0))), bootstrap::CatalogMode::Service),
        ),
        (
            "dev launcher ctl",
            bootstrap::command(
                program,
                Some((0, (0, 0))),
                bootstrap::CatalogMode::Development,
            ),
        ),
        (
            "platform_main ingress",
            ingress::command(program, None, ingress::WAKE_WAITERS, false),
        ),
    ] {
        assert_eq!(untied_workers(&cmd), env_override, "{name}");
    }

    for (name, cmd) in [
        ("dev pack_host", pack_command(&dev_pack)),
        (
            "package dev ctl",
            bootstrap::command(program, None, bootstrap::CatalogMode::PackageDev),
        ),
        (
            "dev ingress",
            ingress::command(program, None, ingress::WAKE_WAITERS, true),
        ),
        ("helper_command", helper_command(program)),
        (
            "local_bucket",
            crate::fleet_dev::local_bucket_command(program),
        ),
        ("fleet_janitor", journal::command(program).unwrap()),
        ("fleet_link", link::command(program).unwrap()),
    ] {
        assert_eq!(untied_workers(&cmd), Some(expected_cap), "{name}");
    }

    let mut dev_default = dev::plain(program, &[]);
    dev_default.env_remove(UNTIED_WORKERS_ENV);
    dev::prepare_environment(&mut dev_default);
    assert_eq!(
        untied_workers(&dev_default),
        Some(capped_default_workers(
            HELPER_DEFAULT_MAX_WORKERS,
            hirsel_rt_kernel::host::sys::allowed_cpu_count(),
        ))
    );

    let mut dev_explicit = dev::plain(program, &[]);
    dev_explicit.env(UNTIED_WORKERS_ENV, "12");
    dev::prepare_environment(&mut dev_explicit);
    assert_eq!(untied_workers(&dev_explicit), Some(12));
}
