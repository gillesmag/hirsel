use super::*;

#[test]
fn developer_diagnostics_follow_the_compiler_build_profile() {
    let enabled = cfg!(any(debug_assertions, feature = "dev-diagnostics"));
    for setting in [
        DevDiag::TraceRequestPhases,
        DevDiag::DisableReturnable,
        DevDiag::ReturnableReport,
        DevDiag::LlvmPrintedOracle,
        DevDiag::StdInventory,
        DevDiag::LspStats,
        DevDiag::ForceIce,
        DevDiag::LlvmNoFacts,
        DevDiag::LlvmPartitionInstructions,
        DevDiag::PerfControl,
    ] {
        assert_eq!(setting.key().is_some(), enabled, "{setting:?}");
    }
    let expected = enabled
        .then(|| std::env::var_os("HIRSEL_LSP_STATS"))
        .flatten();
    assert_eq!(DevDiag::LspStats.get(), expected);
}
