use hirsel_rt_host::udp_net::native::KernelAllowance;

#[test]
fn native_udp_reservations_share_the_kernel_allowance_until_retired() {
    let allowance = KernelAllowance::new(3_000, 1_500);
    let first = allowance.reserve().unwrap();
    let second = allowance.reserve().unwrap();
    assert!(allowance.reserve().is_none());
    drop(first);
    let replacement = allowance.reserve().unwrap();
    assert!(allowance.reserve().is_none());
    drop((second, replacement));
    assert!(KernelAllowance::new(1_499, 1_500).reserve().is_none());
}
