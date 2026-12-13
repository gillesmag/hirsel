//! The runtime's host seam. It links the Linux contained engine and runs the
//! host owners' tests: every host export reaches the runtime through its link
//! contracts, so those tests link in the runtime's test build. Each test module
//! mirrors the host module whose items its tests use.

// Generated code reaches the contained engine only through its C symbols.
#[cfg(any(target_os = "linux", target_os = "macos"))]
extern crate hirsel_rt_contained as _;

/// Host settings schemas with `@validate` hooks (`registry::Settings` behind
/// `Compiler` grants) reach the canonical evaluator through this link contract,
/// keeping `hirsel-rt-host` independent of `hirsel-core-eval` and keeping the
/// evaluator out of binaries without a `Compiler` grant.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[unsafe(no_mangle)]
pub extern "Rust" fn hirsel_rt_install_validation_engine() {
    hirsel_core_eval::validate::install();
}

#[cfg(test)]
mod entry {
    use hirsel_rt_host::entry::*;
    mod cred_rights_tests;
    mod layout_tests;
    mod startup_host_tests;
    mod streamed_seat_tests;
}
#[cfg(test)]
mod entry_grants {
    use hirsel_rt_host::entry::grants::*;
    mod tests;
}
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod operator_listener_tests;
#[cfg(test)]
mod host {
    mod compiler {
        use hirsel_rt_host::host::compiler::*;
        mod tests;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod ingress {
        use hirsel_rt_host::host::ingress::*;
        mod tests;
    }
    #[cfg(target_os = "linux")]
    mod linux {
        use hirsel_rt_host::host::linux::*;
        mod file_tests;
        mod literal_tests;
    }
}
#[cfg(all(test, feature = "record"))]
mod media {
    mod snapshot {
        use hirsel_rt_host::media::snapshot::*;
        mod tests;
    }
}
#[cfg(test)]
mod os {
    mod random {
        use hirsel_rt_host::os::random::*;
        mod tests;
    }
}
#[cfg(test)]
mod os_tls {
    mod cache_tests;
    #[cfg(target_arch = "x86_64")]
    mod gcm {
        use hirsel_rt_host::os_tls::gcm::*;
        mod tests;
    }
    #[cfg(target_arch = "x86_64")]
    mod packet_cipher {
        use hirsel_rt_host::os_tls::packet_cipher::*;
        mod tests;
    }
}
#[cfg(test)]
mod runner_bindings {
    mod adopted {
        use hirsel_rt_host::runner_bindings::adopted::*;
        mod laws;
    }
    mod leases {
        use hirsel_rt_host::runner_bindings::leases::*;
        mod laws;
    }
}
#[cfg(test)]
mod secret {
    use hirsel_rt_host::secret::*;
    mod import_tests;
    mod unwrap_cache_tests;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    mod key {
        use hirsel_rt_host::secret::key::*;
        mod rng_tests;
    }
}
#[cfg(test)]
mod sha512 {
    mod tests;
}
#[cfg(test)]
mod tls {
    use hirsel_rt_host::tls::*;
    mod tests;
}
#[cfg(test)]
mod handover_tests;
#[cfg(test)]
mod tcp_options_tests;
#[cfg(test)]
mod tcp_stamps_tests;
#[cfg(test)]
mod udp_net {
    mod allowance_tests;
    mod stamps_tests;
}
