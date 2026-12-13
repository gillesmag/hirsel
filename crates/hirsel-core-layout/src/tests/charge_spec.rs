use crate::charge;

#[test]
fn charge_v1_matches_the_spec_table() {
    assert_eq!(charge::seq(3, 3), Some(16));
    assert_eq!(charge::map(4, 8, 8), Some(128));
    assert_eq!(charge::counted(12), Some(24));
    assert_eq!(charge::task(8, 4096), Some(4392));
    assert_eq!(charge::resource(16, 256), Some(304));
    assert_eq!(charge::standalone(5), Some(16));
    assert_eq!(charge::span_builder(3, 4), Some(24));
    assert_eq!(charge::channel(2, 24), Some(112));
    assert_eq!(charge::seq_index(3), Some(48));
    assert_eq!(charge::grown_capacity(0, 1), Some(4));
    assert_eq!(charge::grown_capacity(4, 5), Some(8));
    assert_eq!(charge::grown_capacity(8, 100), Some(100));
    assert_eq!(charge::seq(u64::MAX, 2), None);
    assert_eq!(charge::round8(u64::MAX - 3), None);
    for (s, bound) in [
        (2, 9223372036854775804),
        (3, 6148914691236517202),
        (8, 2305843009213693951),
        (9, 2049638230412172400),
        (24, 768614336404564650),
    ] {
        assert_eq!(charge::seq_len_bound(s), Some(bound), "size {s}");
        assert!(charge::seq(bound, s).is_some(), "size {s} admits its bound");
        assert_eq!(charge::seq(bound + 1, s), None, "size {s} refuses one past");
    }
    assert_eq!(charge::seq_len_bound(1), None);
    assert_eq!(charge::seq_len_bound(0), None);
}
