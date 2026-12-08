//! Workspace check, build and test: every member's request in one compiler session. The members run
//! at once on the jobs pool and share the session's exact derivations
//! ([`hirsel_core_driver::working_sets::share_workspace`]); each prints into
//! its own capture ([`hirsel_guard::output`]), which prints in member order.
use super::*;
use hirsel_pkg::{package_dir::MANIFEST, package_manifest::Manifest};
use std::{collections::BTreeMap, io::Write};

#[path = "workspace/report.rs"]
mod report;
use hirsel_test_runner::test_run::TestSession;
use report::{MemberResult, Skip};

/// A member's thread stack: twice the 8 MiB a lone request's main thread
/// usually has, for the same check and walk.
const MEMBER_STACK: usize = 16 << 20;

/// Whose output prints next: member `k` prints, and runs its tests, after
/// every member before it has. A member waits only for members before it,
/// which the pool takes first, so every wait ends.
#[derive(Default)]
struct Turn {
    next: std::sync::Mutex<usize>,
    passed: std::sync::Condvar,
}

impl Turn {
    /// Wait for member `k`'s turn; it passes to `k + 1` when the result drops,
    /// however the member ends.
    fn wait(&self, k: usize) -> impl Drop + '_ {
        let mut next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *next < k {
            next = self
                .passed
                .wait(next)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        struct Pass<'a>(&'a Turn, usize);
        impl Drop for Pass<'_> {
            fn drop(&mut self) {
                *self
                    .0
                    .next
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = self.1 + 1;
                self.0.passed.notify_all();
            }
        }
        Pass(self, k)
    }
}

pub(super) fn route(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
    sdk_describe: bool,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if invocation.options.contains(&Opt::Workspace) {
        run(compiler, invocation)
    } else if let Some(manifest) = check_root(&invocation) {
        run_manifest(compiler, invocation, manifest)
    } else {
        run_compiler(compiler, invocation, None, sdk_describe)
    }
}

fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if invocation.options.contains(&Opt::Json) {
        if invocation.command.name != "test" {
            return Err("--workspace accepts --json only with test".into());
        }
        if invocation
            .options
            .iter()
            .any(|option| matches!(option, Opt::ExplainTests | Opt::LinkOnly))
        {
            return Err(
                "test: --workspace --json cannot be combined with --explain or --link-only".into(),
            );
        }
    }
    if !member_options(&invocation) {
        return Err(
            "--workspace runs every member and refuses -o, --entry, --recipe, --inputs, --against, \
                    --emit, --metrics, --manifest, \
                    --logical-charge-report and --coverage-out."
                .into(),
        );
    }
    let root = invocation.positional.as_deref().unwrap_or(".");
    let _workspace = (invocation.command.name == "test").then(|| {
        hirsel_guard::process_memory_context(format_args!("discovering workspace tests in {root}"))
    });
    let manifest = read_root(root)?.ok_or_else(|| {
        format!(
            "{root}/{MANIFEST}: --workspace needs a workspace root; this is no workspace manifest"
        )
    })?;
    run_manifest(compiler, invocation, manifest)
}

fn read_root(root: &str) -> Result<Option<Manifest>, Box<dyn std::error::Error>> {
    let directory = Path::new(root);
    let manifest = hirsel_pkg::package_workspace::read_manifest(
        &hirsel_pkg::package_files::open_directory(directory)
            .map_err(|error| format!("{root}: {error}"))?,
        directory,
    )?
    .map(|file| Manifest::parse(&file.bytes, &directory.join(MANIFEST)))
    .transpose()?;
    Ok(manifest.filter(|manifest| manifest.workspace.is_some()))
}

fn check_root(invocation: &Request<Opt>) -> Option<Manifest> {
    if invocation.command.name != "check"
        || invocation.options.contains(&Opt::Json)
        || !member_options(invocation)
    {
        return None;
    }
    // Let ordinary discovery report malformed manifests and invalid paths.
    read_root(invocation.positional.as_deref().unwrap_or("."))
        .ok()
        .flatten()
}

fn is_listing(invocation: &Request<Opt>) -> bool {
    invocation.command.name == "test" && invocation.options.contains(&Opt::ListTests)
}

fn member_options(invocation: &Request<Opt>) -> bool {
    !invocation.options.iter().any(|option| {
        matches!(
            option,
            Opt::Output(_)
                | Opt::Entry(_)
                | Opt::Recipe(_)
                | Opt::Inputs(_)
                | Opt::CheckAgainst(_)
                | Opt::Emit(_)
                | Opt::Metrics(_)
                | Opt::ReleaseManifest(_)
                | Opt::LogicalChargeReport(_)
                | Opt::CoverageOut(_)
        )
    })
}

fn run_manifest(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
    manifest: Manifest,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let root = invocation.positional.clone().unwrap_or_else(|| ".".into());
    let Manifest {
        package, workspace, ..
    } = manifest;
    let workspace = workspace.expect("workspace manifest");
    // A root that is also a package is its own first member.
    let test_mode = invocation.command.name == "test";
    let list = is_listing(&invocation);
    let rerun_failures = invocation.options.contains(&Opt::TestFailed);
    let explain = invocation.options.contains(&Opt::ExplainTests);
    let json = invocation.options.contains(&Opt::Json);
    let exact = if test_mode {
        exact_members(&root, &invocation)?
    } else {
        BTreeMap::new()
    };
    let skip_testless = test_mode && exact.is_empty() && !has_ad_hoc_test_root_limit(&invocation);
    let mut filters: Vec<&str> = Vec::new();
    for option in &invocation.options {
        if let Opt::Filter(text) = option
            && test_mode
            && !filters.contains(&text.as_str())
        {
            filters.push(text);
        }
    }
    // A filter that matches no test in any member is refused, alone or beside
    // filters that match.
    let unmatched = |missed: &[&str]| {
        Err::<Outcome, Box<dyn std::error::Error>>(
            missed
                .iter()
                .map(|filter| format!("--filter {filter:?} matches no test in the workspace"))
                .collect::<Vec<_>>()
                .join("; ")
                .into(),
        )
    };
    let members: Vec<_> = package
        .as_ref()
        .map(|_| ".".to_owned())
        .into_iter()
        .chain(workspace.members)
        .filter_map(|member| {
            let skip = if !exact.is_empty() {
                (!exact.contains_key(&Path::new(&root).join(&member).join(MANIFEST)))
                    .then_some(Skip::NotSelected)
            } else {
                (skip_testless && !member_has_tests(&root, &member, package.as_ref()))
                    .then_some(Skip::NoTestSuite)
            };
            (list || json || skip.is_none()).then_some((member, skip))
        })
        .collect();
    if !exact.is_empty() && members.iter().filter(|(_, skip)| skip.is_none()).count() != exact.len()
    {
        return Err("workspace membership changed while selecting tests".into());
    }
    if !filters.is_empty() && members.iter().all(|(_, skip)| skip.is_some()) {
        return unmatched(&filters);
    }
    if members.is_empty() && !list && !json && !rerun_failures {
        return conclude(Outcome::Exit(0));
    }
    let threads = if test_mode {
        1
    } else {
        hirsel_guard::jobs().min(members.len())
    };
    let pool = hirsel_guard::Pool {
        threads,
        stack: MEMBER_STACK,
    };
    let (retain, pressure, remembered_links) =
        test_memory_budget(hirsel_guard::limit().unwrap_or(hirsel_guard::DEFAULT_LIMIT));
    struct MemoryGuard(bool);
    impl Drop for MemoryGuard {
        fn drop(&mut self) {
            if self.0 {
                hirsel_core_driver::working_sets::serve_under(u64::MAX);
                hirsel_core_driver::working_sets::sets().forget();
                hirsel_core_driver::working_sets::release_unused_pages();
            }
        }
    }
    let _memory_guard = MemoryGuard(test_mode);
    if test_mode {
        hirsel_core_driver::working_sets::serve_under(pressure);
    }
    let turn = Turn::default();
    let report = super::test_command::WorkspaceReport::default();
    let results = hirsel_core_driver::working_sets::share_workspace(|| {
        hirsel_guard::in_order_on(
            pool,
            members.iter().enumerate().collect(),
            |(k, (member, skip))| {
                if let Some(reason) = skip {
                    let _turn = turn.wait(k);
                    return Ok((
                        MemberResult::Skipped(*reason),
                        filters.iter().map(|s| s.to_string()).collect(),
                    ));
                }
                // Workspace tests prepare and run one member at a time. Give
                // backend workers the same diagnostic label as the member thread.
                let preparing = test_mode.then(|| {
                    hirsel_guard::process_memory_context(format_args!(
                        "preparing workspace tests for {root}/{member}"
                    ))
                });
                if test_mode {
                    let mut sets = hirsel_core_driver::working_sets::sets();
                    sets.begin(hirsel_core_driver::working_sets::Input::Package(
                        PathBuf::from(format!("{root}/{member}")),
                        None,
                    ));
                    sets.fit(retain);
                }
                let selectors = exact
                    .get(&Path::new(&root).join(member).join(MANIFEST))
                    .map(Vec::as_slice);
                let (result, session, printed, misses) =
                    run_member(compiler, &invocation, &root, member, selectors, &report);
                drop(preparing);
                let _running = test_mode.then(|| {
                    hirsel_guard::process_memory_context(format_args!(
                        "running workspace tests for {root}/{member}"
                    ))
                });
                // A test session stays on the thread that built it.
                let _turn = turn.wait(k);
                print_member_output(printed, list || json, Some(member))?;
                if let (MemberResult::Skipped(reason), false) = (&result, list || json) {
                    println!("skipped: {}", reason.message());
                }
                let result = if let Some(session) = session {
                    match conclude_member(*session, json) {
                        Ok(result) => result,
                        Err(error)
                            if hirsel_core_driver::is_recoverable_damaged_body(error.as_ref()) =>
                        {
                            let (retry_result, retry_session, retry_printed, _) =
                                super::launch::with_damaged_body_repair(|| {
                                    run_member(
                                        compiler,
                                        &invocation,
                                        &root,
                                        member,
                                        selectors,
                                        &report,
                                    )
                                });
                            print_member_output(retry_printed, json, None)?;
                            match retry_session {
                                Some(session) => {
                                    conclude_member(*session, json).unwrap_or_else(|error| {
                                        MemberResult::Exit(report_request_error(error.as_ref()))
                                    })
                                }
                                None => retry_result,
                            }
                        }
                        Err(error) => MemberResult::Exit(report_request_error(error.as_ref())),
                    }
                } else {
                    result
                };
                if test_mode {
                    let mut sets = hirsel_core_driver::working_sets::sets();
                    if result.code() == 101 {
                        sets.forget();
                    } else {
                        sets.settle();
                    }
                    hirsel_core_driver::working_sets::trim_links(remembered_links);
                    sets.fit(retain);
                    drop(sets);
                    hirsel_core_driver::working_sets::release_unused_pages();
                }
                Ok::<_, std::io::Error>((result, misses))
            },
        )
    })?;
    // A valid filter can match the member's checked inventory even if every
    // matching test is absent from its failure history.
    let missed: Vec<&str> = filters
        .iter()
        .copied()
        .filter(|filter| {
            results
                .iter()
                .all(|(_, misses)| misses.iter().any(|m| m == filter))
        })
        .collect();
    let results: Vec<MemberResult> = results.into_iter().map(|(result, _)| result).collect();
    let all_skipped = results
        .iter()
        .all(|result| matches!(result, MemberResult::Skipped(_)));
    if all_skipped && !missed.is_empty() {
        return unmatched(&missed);
    }
    let failed: Vec<_> = members
        .iter()
        .zip(&results)
        .map(|((member, _), result)| (member, result.code()))
        .filter(|&(_, code)| code != 0)
        .collect();
    if json && !missed.is_empty() {
        return unmatched(&missed);
    }
    let no_failures_selected = rerun_failures && !list && !explain && all_skipped;
    let exit_code = failed
        .first()
        .map_or(if no_failures_selected { 2 } else { 0 }, |&(_, code)| code);
    if list {
        report::print_listing(
            members
                .iter()
                .zip(&results)
                .map(|((member, _), result)| (member.as_str(), result)),
            json,
            exit_code,
        )?;
    } else if json {
        report::print_run(
            members
                .iter()
                .zip(results)
                .map(|((member, _), result)| (member.as_str(), result)),
            exit_code,
        )?;
    }
    if !missed.is_empty() {
        return unmatched(&missed);
    }
    if !json {
        if no_failures_selected {
            eprintln!("hirsel: no recorded failed test instances selected");
        } else if !failed.is_empty() {
            let failed: Vec<String> = failed
                .iter()
                .map(|(member, code)| format!("{member} (exit {code})"))
                .collect();
            eprintln!("hirsel: members that failed: {}", failed.join(", "));
        }
    }
    conclude(Outcome::Exit(exit_code))
}

fn print_member_output(
    printed: hirsel_guard::output::Captured,
    report_only: bool,
    header: Option<&str>,
) -> std::io::Result<()> {
    if report_only {
        let mut stderr = hirsel_guard::output::stderr().lock();
        stderr.write_all(&printed.out)?;
        stderr.write_all(&printed.err)
    } else {
        let mut stdout = hirsel_guard::output::stdout().lock();
        if let Some(member) = header {
            writeln!(stdout, "== {member}")?;
        }
        stdout.write_all(&printed.out)?;
        stdout.flush()?;
        drop(stdout);
        hirsel_guard::output::stderr()
            .lock()
            .write_all(&printed.err)
    }
}

fn conclude_member(
    session: TestSession,
    json: bool,
) -> Result<MemberResult, Box<dyn std::error::Error>> {
    if json {
        let (code, report) = session.conclude_json()?;
        Ok(MemberResult::Ran(code, report))
    } else {
        Ok(MemberResult::Exit(session.conclude()?))
    }
}

/// Route exact paths by the owning workspace package. Each member still resolves
/// its own paths and applies the request's package and test admission rules.
fn exact_members<'a>(
    root: &str,
    invocation: &'a Request<Opt>,
) -> Result<BTreeMap<PathBuf, Vec<&'a str>>, Box<dyn std::error::Error>> {
    let mut selectors = invocation
        .options
        .iter()
        .filter_map(|option| match option {
            Opt::TestExact(path) => Some(path.as_str()),
            _ => None,
        })
        .peekable();
    if selectors.peek().is_none() {
        return Ok(BTreeMap::new());
    }
    let workspace = hirsel_pkg::package_workspace::Workspace::discover_for(Path::new(root), false)?
        .ok_or("--workspace needs a workspace root")?;
    let manifests: BTreeMap<_, _> = workspace
        .members
        .into_iter()
        .map(|(id, member)| (id.compiler_id(), member.manifest_path))
        .collect();
    let mut exact: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for written in selectors {
        let path = crate::definition_path::parse(written)
            .ok_or_else(|| crate::definition_path::refusal(written, []))?;
        let manifest = manifests.get(&path.0.package).ok_or_else(|| {
            format!(
                "--exact {written:?}: package {}@{} is outside the workspace",
                path.0.package.name, path.0.package.version
            )
        })?;
        exact.entry(manifest.clone()).or_default().push(written);
    }
    Ok(exact)
}

fn has_ad_hoc_test_root_limit(invocation: &Request<Opt>) -> bool {
    invocation.options.iter().any(|option| {
        matches!(option, Opt::Setting(setting) if setting.split_once('=').is_some_and(|(key, _)| key == "tests.root_limit"))
    })
}

fn member_has_tests(
    root: &str,
    member: &str,
    root_package: Option<&hirsel_pkg::package_manifest::Package>,
) -> bool {
    if member == "." {
        return root_package.is_none_or(|package| package.tests.is_some());
    }
    let directory = Path::new(root).join(member);
    let Ok(dir) = std::fs::File::open(&directory) else {
        return true;
    };
    let Ok(Some(file)) = hirsel_pkg::package_workspace::read_manifest(&dir, &directory) else {
        return true;
    };
    match Manifest::parse(&file.bytes, &directory.join(MANIFEST)) {
        Ok(Manifest {
            package: Some(package),
            ..
        }) => package.tests.is_some(),
        _ => true,
    }
}

fn test_memory_budget(limit: u64) -> (u64, u64, u64) {
    (limit / 4, limit / 2, limit.min(256 << 20))
}

/// `invocation` for `member` of the workspace at `root`, as `hirsel build
/// MEMBER` or `hirsel test MEMBER` would run it, with a build's executable in
/// the member's directory: its exit code, or the test session it built, and
/// what it printed.
fn run_member(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: &Request<Opt>,
    root: &str,
    member: &str,
    selectors: Option<&[&str]>,
    report: &super::test_command::WorkspaceReport,
) -> (
    MemberResult,
    Option<Box<TestSession>>,
    hirsel_guard::output::Captured,
    Vec<String>,
) {
    let directory = format!("{root}/{member}");
    let member_option = |option: &Opt| match option {
        Opt::Workspace => false,
        Opt::Json => !is_listing(invocation),
        Opt::TestExact(path) => selectors.is_none_or(|selected| selected.contains(&path.as_str())),
        _ => true,
    };
    let mut options: Vec<Opt> = invocation
        .options
        .iter()
        .filter(|option| member_option(option))
        .cloned()
        .collect();
    if invocation.command.name == "build" {
        let program = output::default_path(OutputKind::Executable);
        options.push(Opt::Output(format!("{directory}/{}", program.display())));
    }
    let typed: Vec<_> = invocation
        .typed
        .iter()
        .filter(|(option, _)| member_option(option))
        .cloned()
        .collect();
    let ((ran, printed), misses) = super::test_command::member_test(report, member, || {
        hirsel_guard::output::capture(|| {
            match super::launch::retry_damaged_body(|| {
                let request = Request {
                    command: invocation.command,
                    options: options.clone(),
                    positional: Some(directory.clone()),
                    arguments: Vec::new(),
                    typed: typed.clone(),
                };
                run_compiler(compiler, request, None, false)
            }) {
                Ok(Outcome::Exit(code)) => (MemberResult::Exit(code), None),
                Ok(Outcome::TestList(listing)) if listing.0.is_empty() => {
                    (MemberResult::Skipped(Skip::NoMatchingTests), None)
                }
                Ok(Outcome::TestList(listing)) => (MemberResult::Listed(listing), None),
                Ok(Outcome::Test(session))
                    if session.no_tests() && invocation.options.contains(&Opt::TestFailed) =>
                {
                    (MemberResult::Skipped(Skip::NoMatchingTests), None)
                }
                Ok(Outcome::Test(session)) => (MemberResult::Exit(0), Some(session)),
                Ok(Outcome::Launch(_)) => {
                    unreachable!("a workspace member request launches nothing")
                }
                Err(error) if error.is::<super::test_command::Unmatched>() => {
                    (MemberResult::Skipped(Skip::NoMatchingTests), None)
                }
                Err(error) => (
                    MemberResult::Exit(report_request_error(error.as_ref())),
                    None,
                ),
            }
        })
    });
    // A member that panicked exits as a panicking request does.
    let (result, session) = ran.unwrap_or((MemberResult::Exit(101), None));
    (result, session, printed, misses)
}

#[cfg(test)]
#[path = "workspace/selector_tests.rs"]
mod selector_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_test_exports_each_members_law_streams() {
        use hirsel_native_fixtures::PackageLaw;
        let law = PackageLaw::new();
        law.write(
            "work/hirsel.hcfg",
            r#"pkg_v1.Workspace(members: ["left", "right"])"#,
        );
        for member in ["left", "right"] {
            law.library(
                &format!("work/{member}"),
                &format!("local/{member}"),
                "1.0.0",
                "pub fn value() -> u64 { 1u64 }\n",
                r#"dependencies: [], tests: Some(Tests(sources: [("checks.hirsel", "checks")],
                   root_limit: Some(67108864), grants: [Stdout, Stderr], runs: []))"#,
            );
            law.write(
                &format!("work/{member}/checks.hirsel"),
                format!(
                    "@test fn writes(out: Stdout, err: Stderr) -> Result[(), ()] waits {{\n    \
                     result.unwrap(stdout.write(out, \"{member} stdout\\n\"))\n    \
                     result.unwrap(stderr.write(err, \"{member} stderr\\n\"))\n    Ok(())\n}}\n"
                ),
            );
        }
        PackageLaw::pass(law.run(&[
            "test",
            "--workspace",
            "work",
            "--test-outputs",
            "captured",
            "-j2",
        ]));
        for member in ["left", "right"] {
            for stream in ["stdout", "stderr"] {
                let path = law.path(&format!("captured/local/{member}@1/checks/writes.{stream}"));
                assert_eq!(
                    std::fs::read_to_string(path).unwrap(),
                    format!("{member} {stream}\n")
                );
            }
        }
    }

    #[test]
    fn check_workspace_root_checks_every_member_and_keeps_member_selection() {
        use hirsel_native_fixtures::PackageLaw;
        let law = PackageLaw::new();
        law.write(
            "hirsel.hcfg",
            "pkg_v1.Workspace(members: [\"bad\", \"good\"])\n",
        );
        law.library(
            "good",
            "local/good",
            "1.0.0",
            "pub fn value() -> u64 { 1u64 }\n",
            "",
        );
        law.library(
            "bad",
            "local/bad",
            "1.0.0",
            "pub fn value() -> u64 { true }\n",
            "",
        );

        PackageLaw::pass(law.run(&["check", "good"]));
        for args in [&["check"][..], &["check", "--workspace", "."]] {
            let (status, out, err) = law.run(args);
            assert_eq!(status, Some(1), "{out}{err}");
            let rows: Vec<_> = out
                .lines()
                .map(|line| line.split(':').next().unwrap())
                .collect();
            assert_eq!(rows, ["== bad", "not accepted", "== good", "accepted"]);
            assert!(err.contains("bad/bad.hirsel:1:"), "{err}");
            assert!(err.contains("members that failed: bad (exit 1)"), "{err}");
        }
        law.write("bad/bad.hirsel", "pub fn value() -> u64 { 2u64 }\n");
        let out = PackageLaw::pass(law.run(&["check"]));
        let rows: Vec<_> = out
            .lines()
            .map(|line| line.split(':').next().unwrap())
            .collect();
        assert_eq!(rows, ["== bad", "accepted", "== good", "accepted"]);
    }

    #[test]
    fn member_has_tests_skips_testless_and_keeps_tested_or_broken() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("iface")).unwrap();
        std::fs::write(
            root.join("iface/hirsel.hcfg"),
            "pkg_v1.Package(name: \"local/iface\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(
            root.join("app/hirsel.hcfg"),
            "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [], tests: Some(Tests(sources: [(\"test.hirsel\", \"test\")], root_limit: Some(16777216), grants: [], runs: [])))\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("broken")).unwrap();
        std::fs::write(root.join("broken/hirsel.hcfg"), "not valid hcfg\n").unwrap();

        let root_str = root.to_str().unwrap();
        assert!(!member_has_tests(root_str, "iface", None));
        assert!(member_has_tests(root_str, "app", None));
        assert!(member_has_tests(root_str, "broken", None));
        assert!(member_has_tests(root_str, "missing", None));
    }

    #[test]
    fn test_memory_budget_scales_with_limit() {
        let limit = 4u64 << 30;
        let (retain, pressure, links) = test_memory_budget(limit);
        assert_eq!(retain, 1u64 << 30);
        assert_eq!(pressure, 2u64 << 30);
        assert_eq!(links, 256u64 << 20);
        assert_eq!(
            test_memory_budget(128 << 20),
            (32 << 20, 64 << 20, 128 << 20)
        );
    }
}
