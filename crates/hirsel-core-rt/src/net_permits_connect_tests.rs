use crate::net_tests::fds;
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_host::{entry::*, host_file::Files, net::*, provider::*};
use hirsel_rt_kernel::{cause, context, object_abi, provider::*};
use hirsel_test_platform::process as test_process;

const LAW: &str = "net_permits_connect_tests::connect_rule_query_has_no_provider_effects";
const CHILD: &str = "HIRSEL_TEST_NET_PERMITS_CONNECT_CHILD";

#[test]
fn connect_rule_query_has_no_provider_effects() {
    if std::env::var_os(CHILD).is_none() {
        let mut child = test_process::command();
        child.env(CHILD, "1");
        test_process::run_exactly(child, LAW);
        return;
    }
    let rules = [
        "Connect 127.0.0.1/32 8080-8080",
        "Listen 127.0.0.1/32 8081-8081",
        "Connect 0.0.0.0/0 8082-8082 public",
    ]
    .map(|rule| hirsel_core_net::RuleView::address(hirsel_core_net::Rule::parse(rule).unwrap()));
    let config = OsConfig {
        root_limit: 1 << 20,
        grant_mask: GrantKind::Net.bit(),
        stdout_fd: 1,
        stderr_fd: 2,
        net_rules: rules.as_ptr(),
        net_rules_len: rules.len(),
        ..OsConfig::default()
    };
    // SAFETY: the isolated law pins the run, context, registry and configured rules.
    unsafe {
        let owner = hirsel_core_os_process_new(&config);
        assert!(!owner.process.is_null());
        let run = hirsel_core_os_process_config(owner.process);
        let mut context = context::new(1 << 20);
        let mut files = Files::default();
        context.host_files = files.handle().into();
        context.run = run;
        let net = hirsel_core_entry_grant(run, GrantKind::Net as u8, 0);
        let builder = hirsel_core_net_narrow_begin(&mut context, net, 1);
        assert_eq!(builder.error, IoError::OK);
        let empty = hirsel_core_net_narrow_end(&mut context, builder.value, 1);
        assert_eq!(empty.error, IoError::OK);

        let fds_before = fds();
        let sockets_before = files.sockets.len();
        let available_before = context.available();
        for (grant, address, port, expected) in [
            (net, 0x7f000001, 8080, 1),
            (empty.value, 0x7f000001, 8080, 0),
            (net, 0x7f000001, 8079, 0),
            (net, 0x7f000001, 8081, 0),
            (net, 0x7f000001, 8082, 0),
            (net, 0x08080808, 8082, 1),
        ] {
            let result =
                hirsel_core_net_permits_connect(&mut context, grant, 0, 0, address, port, 1);
            assert_eq!(result.error, IoError::OK, "{address:#x}:{port}");
            assert_eq!(result.status, 0);
            assert_eq!(result.value, expected, "{address:#x}:{port}");
            assert_eq!(result.written, 0);
        }
        assert_eq!(fds(), fds_before);
        assert_eq!(files.sockets.len(), sockets_before);
        assert_eq!(context.available(), available_before);
        let mut missing = u64::MAX;
        let denials = hirsel_core_net_denials(&mut context, net, &mut missing, 1);
        assert_eq!(denials.error, IoError::OK);
        assert_eq!((denials.value, denials.written, missing), (0, 0, 0));

        assert!(
            !object_abi::hirsel_core_task_start(&mut context)
                .pointer
                .is_null()
        );
        let retired = files.registry.grant(hirsel_rt_host::provider::RETIRED.0, 0);
        let withdrawn =
            hirsel_core_net_permits_connect(&mut context, retired, 0, 0, 0x7f000001, 8080, 2);
        assert_eq!(withdrawn.status, Outcome::CANCELLED.status);
        let chain = object_abi::hirsel_core_causes_take(&mut context);
        assert!(!chain.is_null());
        let refusal = &*object_abi::hirsel_core_cause_value(chain);
        assert_eq!((refusal.kind(), refusal.site), (cause::BOUNDS, 2));
        object_abi::hirsel_core_causes_drop(chain);
        files.close_all(&mut context);
        hirsel_core_os_process_free(owner.process);
    }
}
