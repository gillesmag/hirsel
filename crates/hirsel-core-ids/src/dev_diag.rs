use std::ffi::OsString;

#[cfg(test)]
#[path = "dev_diag_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DevDiag {
    TraceRequestPhases,
    DisableReturnable,
    ReturnableReport,
    LlvmPrintedOracle,
    StdInventory,
    LspStats,
    ForceIce,
    LlvmNoFacts,
    LlvmPartitionInstructions,
    PerfControl,
    CanaryRusageLog,
}

impl DevDiag {
    pub fn key(self) -> Option<&'static str> {
        #[cfg(any(debug_assertions, feature = "dev-diagnostics"))]
        {
            Some(match self {
                Self::TraceRequestPhases => "HIRSEL_TRACE_REQUEST_PHASES",
                Self::DisableReturnable => "HIRSEL_NO_RETURNABLE",
                Self::ReturnableReport => "HIRSEL_RETURNABLE_REPORT",
                Self::LlvmPrintedOracle => "HIRSEL_LLVM_PRINTED_ORACLE",
                Self::StdInventory => "HIRSEL_STD_INVENTORY",
                Self::LspStats => "HIRSEL_LSP_STATS",
                Self::ForceIce => "HIRSEL_DEBUG_FORCE_ICE",
                Self::LlvmNoFacts => "HIRSEL_LLVM_NO_FACTS",
                Self::LlvmPartitionInstructions => "HIRSEL_LLVM_PARTITION_INSTRUCTIONS",
                Self::PerfControl => "PERF_CTL_FIFO",
                Self::CanaryRusageLog => "HIRSEL_CANARY_RUSAGE_LOG",
            })
        }
        #[cfg(not(any(debug_assertions, feature = "dev-diagnostics")))]
        {
            None
        }
    }

    // The resident installs a client's environment for each request. Startup
    // settings that already cache their values do so in their owning engine.
    pub fn get(self) -> Option<OsString> {
        self.key().and_then(std::env::var_os)
    }

    pub fn is_set(self) -> bool {
        self.get().is_some()
    }
}
