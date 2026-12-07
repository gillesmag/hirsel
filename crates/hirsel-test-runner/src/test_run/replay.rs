//! A recorded test run and its replay (PROG-4, `--replay`): the recording
//! build's launch, then, once it passed untruncated, the replay build's.
use super::launch::{LaunchSpec, Observe};
use super::{Runner, TestOutcome, TestProduct, laws::Sites};
use hirsel_core_driver::{NativeOptions, NativeStop};
use hirsel_core_ids::DefPath;
use std::time::Duration;

/// A recording launch's tape and the options its replay builds from.
pub(super) struct Recording {
    _directory: tempfile::TempDir,
    tape: std::path::PathBuf,
    options: NativeOptions,
}

impl TestProduct<'_> {
    /// The recording build's launch, with `HIRSEL_RECORD` naming its tape.
    pub(super) fn replay_record(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        runner: &Runner,
        laws: bool,
        timeout: Option<Duration>,
    ) -> Result<(LaunchSpec, Recording), NativeStop> {
        use std::os::unix::fs::PermissionsExt;
        if self.0.test_entry(test).is_none() {
            return Err(NativeStop::Entry(format!(
                "{test} is not a discovered @test"
            )));
        }
        let directory = tempfile::tempdir()?;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
        let tape = directory.path().join("test.tape");
        let mut record_options = self.granted(test, options);
        record_options.recording = true;
        record_options.replay = None;
        let slots = super::InheritedSlots::take(&mut record_options);
        let (built, law_sites) = if record_options.llvm_release() {
            let reached = self.0.reachable_recipe(test, &record_options)?;
            let law_sites = laws
                .then(|| Sites::for_reached(self.0, &reached))
                .transpose()?;
            let built = self
                .publish_reached(test, reached, &record_options, None)?
                .assemble()?;
            (built, law_sites)
        } else {
            let mut reached = self.0.reachable_objects(test, &record_options)?;
            let law_sites = laws
                .then(|| Sites::for_reached(self.0, &reached))
                .transpose()?;
            let built = self.0.build_objects(test, &mut reached, &record_options)?;
            (built, law_sites)
        };
        let mut cmd = runner.test_command(&std::fs::canonicalize(&built.executable)?)?;
        if record_options.manifest_test_grants {
            cmd.env(hirsel_core_ids::launch::TEST_MANIFEST_GRANTS_ENV, "1");
        }
        for grant in record_options.exec_grants() {
            grant.approve(&mut cmd);
        }
        cmd.env("HIRSEL_RECORD", &tape);
        let observe = Observe {
            laws: law_sites,
            // The profile is the recorded run's; the replay writes none.
            coverage: record_options
                .coverage
                .is_some()
                .then(|| built.coverage().cloned()),
            foreign: false,
        };
        let spec = LaunchSpec::new(&cmd, slots, observe, timeout)
            .with_image(std::fs::canonicalize(&built.executable)?);
        Ok((
            spec,
            Recording {
                _directory: directory,
                tape,
                options: record_options,
            },
        ))
    }

    /// After the recording run `record`: its own outcome when it did not
    /// pass, else the replay build's launch, which reads `recording`'s tape.
    pub(super) fn replay_after_record(
        &self,
        test: &DefPath,
        recording: &Recording,
        record: TestOutcome,
        runner: &Runner,
        timeout: Option<Duration>,
    ) -> Result<Result<TestOutcome, (LaunchSpec, TestOutcome)>, NativeStop> {
        if !record.passed() {
            return Ok(Ok(record));
        }
        let record_stderr = String::from_utf8_lossy(&record.output.stderr);
        if record_stderr.contains("record: truncated at ") {
            return Err(NativeStop::Entry(record_stderr.trim().to_owned()));
        }
        let spec =
            self.replay_launch(test, &recording.options, &recording.tape, runner, timeout)?;
        Ok(Err((spec, record)))
    }

    /// `--replay --tape TAPE`: the replay build's launch, reading a tape an
    /// earlier recording run of `test` wrote (`--debug` keeps them).
    pub(super) fn replay_kept(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        tape: &std::path::Path,
        runner: &Runner,
        timeout: Option<Duration>,
    ) -> Result<LaunchSpec, NativeStop> {
        let mut record_options = self.granted(test, options);
        record_options.recording = true;
        record_options.replay = None;
        self.replay_launch(test, &record_options, tape, runner, timeout)
    }

    /// The replay build of the recording build `record_options`, reading `tape`.
    fn replay_launch(
        &self,
        test: &DefPath,
        record_options: &NativeOptions,
        tape: &std::path::Path,
        runner: &Runner,
        timeout: Option<Duration>,
    ) -> Result<LaunchSpec, NativeStop> {
        let mut replay_options = record_options.clone();
        replay_options.apply_grants(&hirsel_pkg::package_dir::Grants::default());
        // A recorded test reaches only contained code (FFI-8), whose
        // Foreign[I] grant is a marker the tape does not carry (FFI-14).
        replay_options
            .foreign_grants
            .clone_from(&record_options.foreign_grants);
        replay_options.output = replay_options.output.with_extension("replay");
        replay_options.replay = Some(hirsel_core_driver::ReplayPlan {
            path: tape
                .to_str()
                .ok_or_else(|| NativeStop::Entry("tape path is not UTF-8".into()))?
                .to_owned(),
            diagnose: false,
        });
        let replay_built = self.0.build(test, &replay_options)?;
        let replay = runner.test_command(&std::fs::canonicalize(&replay_built.executable)?)?;
        let observe = Observe {
            laws: None,
            coverage: None,
            foreign: false,
        };
        Ok(LaunchSpec::new(
            &replay,
            Default::default(),
            observe,
            timeout,
        ))
    }
}

/// The replay's verdict: `Sealed` is the replay's own outcome; any other
/// expected verdict is the recording's outcome when the replay reported it.
pub(super) fn verdict(
    record: TestOutcome,
    replay: TestOutcome,
    expect_verdict: Option<&str>,
) -> Result<TestOutcome, NativeStop> {
    let wall_time = record.wall_time + replay.wall_time;
    if replay.timed_out || expect_verdict.unwrap_or("Sealed") == "Sealed" {
        return Ok(TestOutcome {
            wall_time,
            laws: record.laws,
            coverage: record.coverage,
            ..replay
        });
    }
    let expected = expect_verdict.unwrap();
    let replay_stderr = String::from_utf8_lossy(&replay.output.stderr);
    let prefix = format!("replay: {expected}");
    if replay.output.status.code() == Some(1)
        && replay_stderr.lines().any(|line| line.starts_with(&prefix))
    {
        return Ok(TestOutcome {
            wall_time,
            ..record
        });
    }
    Err(NativeStop::Entry(format!(
        "expected replay verdict `{expected}`, got status {:?}: {}",
        replay.output.status.code(),
        replay_stderr.trim()
    )))
}
