//! Run-owned environment data and CAP-7 attenuation.
use crate::{entry, host_file};
use hirsel_core_net::{EnvPatterns, EnvSnapshot};
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, IoError, Outcome},
};
use std::{os::unix::ffi::OsStringExt, ptr, sync::Arc};

pub struct Entry {
    name: String,
    _value: Vec<u8>,
    name_view: Buffer,
    value_view: Option<Buffer>,
}

// The carriers point into this entry's immutable heap allocations. A language
// view borrows the entry and never acquires write or drop authority.
unsafe impl Send for Entry {}
unsafe impl Sync for Entry {}

/// Pins the root environment snapshot and installs its teardown at grant startup.
pub(crate) type Binding = hirsel_rt_kernel::installed::Installed<Box<Env>>;

pub struct Env {
    patterns: EnvPatterns,
    entries: Arc<[Entry]>,
}

impl Env {
    pub(crate) fn snapshot(patterns: EnvPatterns) -> Self {
        let mut entries: Vec<_> = std::env::vars_os()
            .filter_map(|(name, value)| {
                let name = name.into_string().ok()?;
                use hirsel_core_ids::launch::{
                    TEST_ADMISSION_ORDINAL_ENV, TEST_ADMISSION_REPORT_ENV,
                    TEST_MANIFEST_GRANTS_ENV, TEST_SCHEDULE_ENV,
                };
                if matches!(
                    name.as_str(),
                    TEST_ADMISSION_ORDINAL_ENV
                        | TEST_ADMISSION_REPORT_ENV
                        | TEST_MANIFEST_GRANTS_ENV
                        | TEST_SCHEDULE_ENV
                ) {
                    return None;
                }
                #[cfg(feature = "charge-observation")]
                if hirsel_core_ids::launch::TestSweep::Io
                    .environment()
                    .contains(&name.as_str())
                {
                    return None;
                }
                patterns.covers(&name).then(|| (name, value.into_vec()))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|a, b| a.0 == b.0);
        Self::new(EnvSnapshot { patterns, entries })
    }

    pub fn new(snapshot: EnvSnapshot) -> Self {
        let view = |bytes: &[u8]| Buffer {
            data: bytes.as_ptr().cast_mut(),
            len: bytes.len(),
            capacity: 0,
        };
        Self {
            patterns: snapshot.patterns,
            entries: snapshot
                .entries
                .into_iter()
                .map(|(name, value)| Entry {
                    name_view: view(name.as_bytes()),
                    value_view: std::str::from_utf8(&value).ok().map(|s| view(s.as_bytes())),
                    name,
                    _value: value,
                })
                .collect(),
        }
    }

    #[cfg(feature = "record")]
    pub fn record(&self) -> EnvSnapshot {
        EnvSnapshot {
            patterns: self.patterns.clone(),
            entries: self
                .covered()
                .map(|row| (row.name.clone(), row._value.clone()))
                .collect(),
        }
    }

    pub fn handle(&self) -> u64 {
        ptr::from_ref(self) as u64
    }

    fn covered(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|row| self.patterns.covers(&row.name))
    }
}

pub(crate) struct Grant {
    _env: Box<Env>,
    payer: hirsel_rt_kernel::funding::Payer,
    charge: u64,
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.payer.refund(self.charge);
    }
}

/// # Safety
/// `handle` is the pinned Env designation in this run's grant registry.
pub unsafe fn from_handle<'a>(handle: u64) -> &'a Env {
    unsafe { &*(handle as *const Env) }
}

unsafe fn env<'a>(context: *mut Context, grant: u64) -> &'a Env {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        from_handle(entry::hirsel_core_capability_handle(context, grant))
    }
}

/// # Safety
/// `grant` is a live Env. `name` borrows a live String carrier for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_env_get(
    context: *mut Context,
    grant: u64,
    name: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        let env = env(context, grant);
        #[expect(
            clippy::disallowed_methods,
            reason = "the name is a Hirsel String, UTF-8 by construction"
        )]
        let name = std::str::from_utf8_unchecked(crate::tls::bytes(&*name));
        if !env.patterns.covers(name) {
            return crate::os_net::signal(1);
        }
        let Ok(i) = env
            .entries
            .binary_search_by(|row| row.name.as_str().cmp(name))
        else {
            return Outcome::default();
        };
        let Some(view) = &env.entries[i].value_view else {
            return crate::os_net::signal(2);
        };
        Outcome {
            value: ptr::from_ref(view) as u64,
            ..Outcome::default()
        }
    }
}

/// # Safety
/// `grant` is a live Env in the context's run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_env_len(
    context: *mut Context,
    grant: u64,
    _site: u64,
) -> Outcome {
    Outcome {
        value: unsafe { env(context, grant) }.covered().count() as u64,
        ..Outcome::default()
    }
}

/// # Safety
/// `grant` is a live Env in the context's run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_env_name(
    context: *mut Context,
    grant: u64,
    index: u64,
    _site: u64,
) -> Outcome {
    let value = unsafe { env(context, grant) }
        .covered()
        .nth(index as usize)
        .map_or(0, |row| ptr::from_ref(&row.name_view) as u64);
    Outcome {
        value,
        ..Outcome::default()
    }
}

/// # Safety
/// `grant` is a live Env. `names` borrows a live String carrier for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_env_narrow(
    context: *mut Context,
    grant: u64,
    names: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        let env = env(context, grant);
        #[expect(
            clippy::disallowed_methods,
            reason = "the names are a Hirsel String, UTF-8 by construction"
        )]
        let names = std::str::from_utf8_unchecked(crate::tls::bytes(&*names));
        let Some(filter) = EnvPatterns::parse(names) else {
            return crate::os_net::signal(1);
        };
        let patterns = env.patterns.intersect(&filter);
        let charge = patterns.charge();
        let payer = (*context).current.payer();
        if let Err(capacity) = payer.admit_run_owned(charge) {
            return Outcome {
                value: capacity.requested,
                error: IoError { tag: 2, code: 0 },
                written: capacity.available,
                ..Outcome::default()
            };
        }
        let narrowed = Box::new(Env {
            patterns,
            entries: Arc::clone(&env.entries),
        });
        let handle = narrowed.handle();
        let provider = *entry::hirsel_core_capability_provider(context, grant);
        let files = &*host_file::files(context);
        files.registry.run_grants().env_grants.push(Grant {
            _env: narrowed,
            payer,
            charge: charge.unwrap(),
        });
        Outcome {
            value: files.registry.host_grant(provider, handle, entry::ENV),
            ..Outcome::default()
        }
    }
}
