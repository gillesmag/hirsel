use std::fmt;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use hirsel_config_schema::host_v1::RegistryReadiness;

use super::session::{HostReply, Launch, Mode};

const ARGUMENT: &str = "--runner-slow-request-flight";
const MIN_THRESHOLD_MS: u64 = 1_000;
const MIN_INTERVAL_MS: u64 = 60_000;
const MAX_MEMORY_BYTES: u64 = 65_536;
const MIN_MEMORY_BYTES: u64 = 8_192;

/// The fixed-width Runner lifecycle diagnostic. The host retains only counters
/// between emissions, including when many packed Places share the launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sample {
    pub(super) deadline_miss: bool,
    pub(super) worker_ns: Option<u64>,
    pub(super) store_reply_ns: Option<u64>,
    pub(super) total_ns: u64,
    pub(super) observed: u64,
    pub(super) suppressed: u64,
    pub(super) lost: u64,
}

#[derive(Debug)]
pub(super) struct Recorder {
    threshold_ms: u64,
    interval: Duration,
    last: Option<Instant>,
    observed: u64,
    suppressed: u64,
    lost: u64,
}

impl Recorder {
    pub(super) fn from_host(settings: Option<&RegistryReadiness>) -> Result<Option<Self>, String> {
        let Some(settings) = settings.filter(|settings| settings.enabled == Some(true)) else {
            return Ok(None);
        };
        let threshold_ms = settings.threshold_ms.unwrap_or(MIN_THRESHOLD_MS);
        let memory_bytes = settings.memory_bytes.unwrap_or(MAX_MEMORY_BYTES);
        let interval_ms = settings.interval_ms.unwrap_or(MIN_INTERVAL_MS);
        let fits_ns = |ms: u64| ms.checked_mul(1_000_000).is_some();
        if threshold_ms < MIN_THRESHOLD_MS || !fits_ns(threshold_ms) {
            return Err("registry_readiness.threshold_ms must be at least 1000 and fit monotonic nanoseconds".into());
        }
        if !(MIN_MEMORY_BYTES..=MAX_MEMORY_BYTES).contains(&memory_bytes) {
            return Err("registry_readiness.memory_bytes must be between 8192 and 65536".into());
        }
        if interval_ms < MIN_INTERVAL_MS || !fits_ns(interval_ms) {
            return Err("registry_readiness.interval_ms must be at least 60000 and fit monotonic nanoseconds".into());
        }
        Ok(Some(Self {
            threshold_ms,
            interval: Duration::from_millis(interval_ms),
            last: None,
            observed: 0,
            suppressed: 0,
            lost: 0,
        }))
    }

    pub(super) fn configure(recorder: Option<&Self>, launch: &mut Launch) {
        launch.args.retain(|word| {
            word != ARGUMENT
                && !word
                    .strip_prefix(ARGUMENT)
                    .is_some_and(|tail| tail.starts_with('='))
        });
        if let Some(recorder) = recorder
            && matches!(launch.mode, Mode::Serving(..))
            && launch.recording.is_none()
        {
            launch.args.push(format!(
                "{ARGUMENT}={},{}",
                recorder.threshold_ms,
                recorder.interval.as_millis()
            ));
        }
    }

    pub(super) fn offer(&mut self, sample: Sample) {
        self.record(sample, Instant::now, hirsel_guard::output::stderr());
    }

    fn record(&mut self, sample: Sample, now: impl Fn() -> Instant, mut stderr: impl Write) {
        self.observed = self.observed.saturating_add(sample.observed);
        self.lost = self.lost.saturating_add(sample.lost);
        self.suppressed = self.suppressed.saturating_add(sample.suppressed);
        if self
            .last
            .is_some_and(|last| now().duration_since(last) < self.interval)
        {
            self.suppressed = self.suppressed.saturating_add(1);
            return;
        }

        let terminal = if sample.deadline_miss {
            "deadline_miss"
        } else {
            "replied"
        };
        let worker = Stage(sample.worker_ns);
        let store_reply = Stage(sample.store_reply_ns);
        let total = sample.total_ns;
        let reply = Stage((!sample.deadline_miss).then_some(total));
        let (observed, suppressed, lost) = (self.observed, self.suppressed, self.lost);
        if writeln!(
            stderr,
            "runner request terminal={terminal} dispatch_ns=0 worker_ns={worker} store_reply_ns={store_reply} reply_ns={reply} total_ns={total} observed={observed} suppressed={suppressed} lost={lost}"
        ).is_ok() {
            self.observed = 0;
            self.suppressed = 0;
            self.lost = 0;
        } else {
            self.lost = self.lost.saturating_add(1);
        }
        self.last = Some(now());
    }
}

struct Stage(Option<u64>);

impl fmt::Display for Stage {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(ns) => fmt::Display::fmt(&ns, out),
            None => out.write_str("-"),
        }
    }
}

pub(super) fn consume(recorder: &mut Option<Recorder>, reply: HostReply) -> Option<HostReply> {
    match reply {
        HostReply::Flight(sample) => {
            if let Some(recorder) = recorder {
                recorder.offer(sample);
            }
            None
        }
        reply => Some(reply),
    }
}

#[cfg(test)]
mod laws {
    use super::*;
    use hirsel_config_schema::{Config, Limits, host_v1::Host};

    #[test]
    fn host_opt_in_and_limits() {
        for (fields, enabled) in [
            ("", false),
            ("enabled: Some(false)", false),
            ("enabled: Some(true)", true),
        ] {
            let text =
                format!("host_v1.Host(registry_readiness: Some(RegistryReadiness({fields})))");
            let host = Host::read(text.as_bytes(), Limits::default()).unwrap();
            let recorder = Recorder::from_host(host.registry_readiness.as_ref()).unwrap();
            assert_eq!(recorder.is_some(), enabled);
            if let Some(recorder) = recorder {
                assert_eq!(recorder.threshold_ms, 1_000);
                assert_eq!(recorder.interval, Duration::from_secs(60));
            }
        }
        for (field, value) in [
            ("threshold_ms", 999),
            ("memory_bytes", 65_537),
            ("interval_ms", 59_999),
        ] {
            let text = format!(
                "host_v1.Host(registry_readiness: Some(RegistryReadiness(enabled: Some(true), {field}: Some({value}))))"
            );
            let host = Host::read(text.as_bytes(), Limits::default()).unwrap();
            assert!(
                Recorder::from_host(host.registry_readiness.as_ref())
                    .unwrap_err()
                    .contains(field)
            );
        }
    }

    #[test]
    fn only_a_serving_launch_gets_the_host_setting() {
        use super::super::session::{Group, InstallKind, Recording, tests::serve_fixture};

        let host = Host::read(
            b"host_v1.Host(registry_readiness: Some(RegistryReadiness(enabled: Some(true), threshold_ms: Some(1200), interval_ms: Some(90000))))",
            Limits::default(),
        )
        .unwrap();
        let recorder = Recorder::from_host(host.registry_readiness.as_ref()).unwrap();
        let mut launch = Launch {
            group: Group {
                name: "test".into(),
                incarnation: 1,
            },
            assembly: Vec::new(),
            args: vec!["app-option".into(), format!("{ARGUMENT}=15,20")],
            mode: Mode::Serving(1, serve_fixture(0, None)),
            recording: None,
            assets: None,
            place: None,
            seat: None,
            memory: None,
        };
        Recorder::configure(None, &mut launch);
        assert_eq!(launch.args, ["app-option"]);
        Recorder::configure(recorder.as_ref(), &mut launch);
        assert_eq!(
            launch.args,
            ["app-option", "--runner-slow-request-flight=1200,90000"]
        );
        launch.recording = Some(Recording {
            id: vec![0; 16],
            destination: "tape".into(),
        });
        Recorder::configure(recorder.as_ref(), &mut launch);
        assert_eq!(launch.args, ["app-option"]);
        launch.recording = None;
        launch.mode = Mode::Install(1, InstallKind::Genesis, Vec::new());
        Recorder::configure(recorder.as_ref(), &mut launch);
        assert_eq!(launch.args, ["app-option"]);
    }

    #[test]
    fn summary_and_minute_gate() {
        let host = Host::read(
            b"host_v1.Host(registry_readiness: Some(RegistryReadiness(enabled: Some(true))))",
            Limits::default(),
        )
        .unwrap();
        let mut recorder = Recorder::from_host(host.registry_readiness.as_ref())
            .unwrap()
            .unwrap();
        let begin = Instant::now();
        let mut output = Vec::new();
        let slow = Sample {
            deadline_miss: false,
            worker_ns: Some(250_000_000),
            store_reply_ns: Some(1_250_000_000),
            total_ns: 1_250_000_000,
            observed: 4,
            suppressed: 0,
            lost: 0,
        };
        recorder.record(slow, || begin, &mut output);
        let first = "runner request terminal=replied dispatch_ns=0 worker_ns=250000000 store_reply_ns=1250000000 reply_ns=1250000000 total_ns=1250000000 observed=4 suppressed=0 lost=0\n";
        assert_eq!(output, first.as_bytes());
        let lost = Sample {
            observed: 8,
            lost: 7,
            ..slow
        };
        recorder.record(lost, || begin + Duration::from_secs(59), &mut output);
        assert_eq!(output, first.as_bytes());
        let miss = Sample {
            deadline_miss: true,
            worker_ns: None,
            store_reply_ns: None,
            total_ns: 1,
            observed: 1,
            suppressed: 0,
            lost: 0,
        };
        recorder.record(miss, || begin + Duration::from_secs(60), &mut output);
        assert_eq!(
            &output[first.len()..],
            b"runner request terminal=deadline_miss dispatch_ns=0 worker_ns=- store_reply_ns=- reply_ns=- total_ns=1 observed=9 suppressed=1 lost=7\n"
        );
    }
}
