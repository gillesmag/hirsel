//! The entry's link-plan policy: every input the environment does not cover.
use crate::native::NativeOptions;
use std::os::unix::ffi::OsStrExt;

/// Every link-plan input the environment does not cover, canonically: the
/// root limit, grant mask, explicit Net rules, ordered directories, charge-report
/// path, recording flag, optional replay plan and the entry's provider
/// bindings, one slot per parameter. The plan's other fields are the entry's:
/// `symbol` is the entry's
/// identity, `layout`, `exit_offset`, `error_text` and `parameters` are read from the entry
/// body (its record's address and the declaration part), `cleanup` is the
/// cleanup instance's identity. The request's source map is the link's, and
/// the executable key takes its digest.
pub fn policy(options: &NativeOptions) -> Policy<'_> {
    let NativeOptions {
        root_limit,
        grant_mask,
        cores,
        net_rules,
        unix_roots,
        secret_grants,
        cred_grants,
        delegated_places,
        hub_entries,
        child_calls,
        env_patterns,
        directories,
        foreign_grants,
        exec_grants,
        loader_pools,
        logical_charge_report,
        recording,
        replay,
        place_allowance,
        default_place_root,
        entry_providers,
        // The entry plan carries it, as it links the `places` operations.
        accepts_place_links: _,
        // `native::environment` covers these.
        compiler: _,
        backend: _,
        codegen: _,
        target: _,
        coverage: _,
        test_sweep: _,
        store_teardown: _,
        capture: _,
        output_kind: _,
        // The toolchain image and link recipe name these.
        runtime: _,
        registered_runtime_digest: _,
        link: _,
        observed: _,
        // The start plan carries these, and the executable key hashes the
        // plan (`native::link_objects`).
        stack_reserve: _,
        workers: _,
        law_timing: _,
        sim_providers: _,
        sim_config: _,
        // Not link-plan inputs of the entry. A caller that reads one keys it
        // beside the policy (the test pass key, `request_record::native_tuple`).
        instance_limit: _,
        debug_lines: _,
        module_exports: _,
        standalone: _,
        require_entry_grants: _,
        sizing: _,
        platform: _,
        manifest_test_grants: _,
        keep_image: _,
        cas: _,
        output: _,
        remote: _,
        verdict_epochs: _,
    } = options;
    (
        *root_limit,
        *grant_mask,
        (net_rules, unix_roots),
        (
            secret_grants,
            cred_grants,
            delegated_places,
            hub_entries,
            child_calls,
        ),
        env_patterns.as_ref(),
        directories,
        foreign_grants,
        (exec_grants, loader_pools),
        logical_charge_report
            .as_ref()
            .map(|p| p.as_os_str().as_bytes()),
        *recording,
        replay.as_ref(),
        (*place_allowance, *default_place_root),
        entry_providers,
        *cores,
    )
}
pub type Policy<'a> = (
    u64,
    u64,
    (
        &'a [hirsel_core_net::GrantRule],
        &'a std::collections::BTreeMap<String, String>,
    ),
    (
        &'a [hirsel_core_net::SecretGrant],
        &'a [hirsel_core_net::CredGrant],
        &'a std::collections::BTreeMap<String, String>,
        &'a std::collections::BTreeMap<String, String>,
        &'a std::collections::BTreeMap<String, (String, String)>,
    ),
    Option<&'a hirsel_core_net::EnvPatterns>,
    &'a [String],
    &'a std::collections::BTreeSet<String>,
    (&'a [hirsel_pkg::exec_binding::ExecBinding], &'a [String]),
    Option<&'a [u8]>,
    bool,
    Option<&'a crate::native::ReplayPlan>,
    (Option<u64>, Option<u64>),
    &'a [crate::native::EntryProvider],
    Option<u32>,
);
