use hirsel_core_net::udp::Options;
use hirsel_rt_host::udp_net::native::KernelAllowance;

// Bug caught: explicit recv_bytes/send_bytes ignoring or under-charging host.udp.kernel_bytes,
// or failing to refund the exact reserved amount on retirement.
#[test]
fn native_udp_reservations_share_the_kernel_allowance_until_retired() {
    let default_opts = Options::new(1, 1536, 0, 0).unwrap();
    let allowance = KernelAllowance::new(3_000, 750, 750);
    let first = allowance.reserve(default_opts).unwrap();
    let second = allowance.reserve(default_opts).unwrap();
    assert!(allowance.reserve(default_opts).is_none());
    drop(first);
    let replacement = allowance.reserve(default_opts).unwrap();
    assert!(allowance.reserve(default_opts).is_none());
    drop((second, replacement));
    assert!(
        KernelAllowance::new(1_499, 750, 750)
            .reserve(default_opts)
            .is_none()
    );

    // Explicit buffer sizes reserve their requested amounts and refuse above the allowance.
    let explicit = Options::new(1, 1536, 2_000, 1_000).unwrap();
    let held = allowance.reserve(explicit).unwrap();
    assert!(allowance.reserve(default_opts).is_none());
    assert!(
        allowance
            .reserve(Options::new(1, 1536, 3_001, 0).unwrap())
            .is_none()
    );
    assert!(
        allowance
            .reserve(Options::new(1, 1536, 0, 3_001).unwrap())
            .is_none()
    );
    drop(held);
    // Mixed explicit recv + default send (2_000 + 750 = 2_750 <= 3_000).
    let mixed = allowance
        .reserve(Options::new(1, 1536, 2_000, 0).unwrap())
        .unwrap();
    assert!(allowance.reserve(default_opts).is_none());
    drop(mixed);
}
