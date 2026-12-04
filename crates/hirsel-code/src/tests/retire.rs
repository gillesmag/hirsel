use super::trap_write_range;
use hirsel_core_layout::Arch;
use std::panic::catch_unwind;

#[test]
fn trap_ranges_fit_the_mapping_and_the_instruction_width() {
    for arch in [Arch::X86_64, Arch::Aarch64] {
        assert_eq!(trap_write_range(arch, 0x1000, 8, 4, 8), Some((0x1004, 4)));
        assert_eq!(trap_write_range(arch, 0, 0, 0, 0), None);
        assert_eq!(trap_write_range(arch, 0x1000, 8, 1, 1), None);
        for (writer, from, to) in [
            (0x1000, 4, 0),
            (0x1000, 4, 12),
            (0x1000, 12, 12),
            (usize::MAX - 3, 0, 4),
        ] {
            assert!(catch_unwind(|| trap_write_range(arch, writer, 8, from, to)).is_err());
        }
    }
    assert_eq!(
        trap_write_range(Arch::X86_64, 0x1000, 8, 1, 2),
        Some((0x1001, 1))
    );
    for (writer, from, to) in [(0x1001, 0, 4), (0x1000, 1, 5), (0x1000, 0, 5)] {
        assert!(catch_unwind(|| trap_write_range(Arch::Aarch64, writer, 8, from, to)).is_err());
    }
}
