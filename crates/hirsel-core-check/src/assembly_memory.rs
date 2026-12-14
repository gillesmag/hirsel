//! Opt-in process measurements at release assembly boundaries.
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Sample {
    pub phase: &'static str,
    pub pid: u32,
    pub active_partitions: usize,
    /// Sum of the canonical uncompressed body lengths represented by the
    /// decoded IR. Allocator overhead and LLVM memory are in the process metrics.
    pub decoded_body_bytes_retained: u64,
    pub pss_anon_bytes: Option<u64>,
    pub pss_file_bytes: Option<u64>,
    pub vm_data_bytes: Option<u64>,
}

pub struct Probe {
    stderr: bool,
    #[cfg(any(test, feature = "native-test-fixtures"))]
    samples: Option<TestSamples>,
}

#[cfg(any(test, feature = "native-test-fixtures"))]
type TestSamples = std::sync::Arc<std::sync::Mutex<Vec<Sample>>>;

#[cfg(any(test, feature = "native-test-fixtures"))]
thread_local! {
    static SAMPLES: std::cell::RefCell<Option<TestSamples>> = const { std::cell::RefCell::new(None) };
}

impl Probe {
    pub fn enabled() -> Option<Self> {
        let stderr = std::env::var_os("HIRSEL_TRACE_ASSEMBLY_MEMORY").is_some_and(|v| v == "1");
        #[cfg(any(test, feature = "native-test-fixtures"))]
        let samples = SAMPLES.with_borrow(Clone::clone);
        #[cfg(any(test, feature = "native-test-fixtures"))]
        let enabled = stderr || samples.is_some();
        #[cfg(not(any(test, feature = "native-test-fixtures")))]
        let enabled = stderr;
        enabled.then_some(Self {
            stderr,
            #[cfg(any(test, feature = "native-test-fixtures"))]
            samples,
        })
    }

    pub fn sample(
        &self,
        phase: &'static str,
        active_partitions: usize,
        decoded_body_bytes_retained: u64,
    ) {
        let (pss_anon_bytes, pss_file_bytes) = crate::host::current_process_pss();
        let sample = Sample {
            phase,
            pid: std::process::id(),
            active_partitions,
            decoded_body_bytes_retained,
            pss_anon_bytes,
            pss_file_bytes,
            vm_data_bytes: hirsel_guard::data_used(),
        };
        if self.stderr {
            eprintln!(
                "hirsel-assembly-memory {}",
                serde_json::to_string(&sample).expect("assembly memory sample serializes")
            );
        }
        #[cfg(any(test, feature = "native-test-fixtures"))]
        if let Some(samples) = &self.samples {
            samples.lock().unwrap().push(sample);
        }
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn collect<T>(work: impl FnOnce() -> T) -> (T, Vec<Sample>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SAMPLES.take();
        }
    }
    let samples = TestSamples::default();
    assert!(SAMPLES.replace(Some(samples.clone())).is_none());
    let reset = Reset;
    let result = work();
    drop(reset);
    let samples = std::sync::Arc::try_unwrap(samples)
        .unwrap()
        .into_inner()
        .unwrap();
    (result, samples)
}
