//! Marshalling for the private core.compiler host row. The ordinary Hirsel
//! wrapper owns the request bytes and constructs the public typed result.
use crate::{
    AuthorityVerdict, CheckLibraryCaps, CheckLibraryRequest, CheckedBinding, CheckedLibrary,
    EvaluateLimits, GrantSettings, HistoryRow, ImageCache, LibraryEntry, Limit, Refusal, Service,
    parse_digest, read_source,
};
use hirsel_core_ids::ContentHash;

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, atomic::AtomicBool};

pub mod module;

struct Bound {
    admitted_bytes: Mutex<u64>,
    service: Service,
    _scratch: tempfile::TempDir,
}

/// One host designation shares its supervisor seats and private directory
/// between every call. An unused designation creates no files.
pub struct Designation {
    worker: PathBuf,
    bounds: CheckLibraryCaps,
    images: ImageCache,
    evaluate: EvaluateLimits,
    workers: usize,
    queue: usize,
    bound: Mutex<Option<Arc<Bound>>>,
}

impl Designation {
    pub fn new(worker: PathBuf, settings: GrantSettings) -> Self {
        Self {
            worker,
            bounds: settings.check,
            images: settings.images,
            evaluate: settings.evaluate,
            workers: settings.workers,
            queue: settings.queue,
            bound: Default::default(),
        }
    }

    fn service(&self) -> std::io::Result<Arc<Bound>> {
        if !self.worker.is_absolute() {
            return Err(std::io::Error::other(
                "compiler worker requires an absolute path",
            ));
        }
        let mut bound = self.bound.lock().unwrap();
        if let Some(bound) = bound.as_ref() {
            return Ok(bound.clone());
        }
        let scratch = tempfile::Builder::new()
            .prefix("hirsel-compiler-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let service = Service::new(
            self.worker.clone(),
            scratch.path().into(),
            crate::Caps {
                cpu_seconds: self.bounds.cpu_seconds,
                memory_bytes: self.bounds.memory_bytes,
                wall_ms: self.bounds.wall_ms,
                input_bytes: self.bounds.max_raw_content_bytes,
                output_bytes: self.bounds.output_bytes,
                diagnostics_bytes: self.bounds.diagnostics_bytes,
            },
            self.workers,
            self.queue,
            u64::MAX,
        )
        .with_images(
            self.images
                .directory
                .clone()
                .unwrap_or_else(|| scratch.path().join("images")),
            self.images.byte_limit,
        );
        let service = Arc::new(Bound {
            admitted_bytes: Mutex::default(),
            service,
            _scratch: scratch,
        });
        *bound = Some(service.clone());
        Ok(service)
    }

    /// Validate the borrowed grant message before a helper can copy it or open scratch.
    pub fn admit(&self, input: &[u8], source: Option<&[u8]>) -> Result<(), (u64, Vec<u8>)> {
        if let Some(path) = source {
            if path.len() > read_source::MAX_REQUEST {
                return Err((1, Vec::new()));
            }
            if input.len() as u64 > self.bounds.max_raw_content_bytes {
                return Err(refusal(Refusal::Limit(Limit::Input)));
            }
            return Ok(());
        }
        admit(Input(input), self.bounds).map_err(refusal)
    }

    /// Dispatch the private, length-delimited core.compiler row.
    pub fn check(&self, input: &[u8]) -> (u64, Vec<u8>) {
        self.check_cancellable(input, &AtomicBool::new(false))
    }

    pub fn check_cancellable(&self, input: &[u8], cancelled: &AtomicBool) -> (u64, Vec<u8>) {
        if input.is_empty() {
            return self.input_limits();
        }
        if let Err(answer) = self.admit(input, None) {
            return answer;
        }
        self.run_admitted(input, cancelled)
    }

    pub fn input_limits(&self) -> (u64, Vec<u8>) {
        let b = self.bounds;
        (
            0,
            [
                b.max_raw_content_bytes,
                b.max_total_content_bytes,
                b.max_packages as u64,
                b.max_history_metadata_bytes,
                b.cpu_seconds,
                b.memory_bytes,
                b.wall_ms,
                b.output_bytes,
                b.diagnostics_bytes as u64,
                self.workers as u64,
                self.queue as u64,
                self.evaluate.steps,
                self.evaluate.bytes,
            ]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect(),
        )
    }

    pub fn run_admitted(&self, input: &[u8], cancelled: &AtomicBool) -> (u64, Vec<u8>) {
        match self.service() {
            Ok(bound) => check(&bound.service, self.bounds, input, cancelled),
            Err(error) => (9, error.to_string().into_bytes()),
        }
    }

    /// Read one source member through the same confined worker service.
    pub fn read_source_cancellable(
        &self,
        content: &[u8],
        path: &[u8],
        limit: u64,
        cancelled: &AtomicBool,
    ) -> (u64, Vec<u8>) {
        if let Err(answer) = self.admit(content, Some(path)) {
            return answer;
        }
        let answer = self
            .service()
            .map_err(crate::unavailable)
            .and_then(|bound| {
                read_source::run(&bound.service, self.bounds, content, path, limit, cancelled)
            })
            .and_then(read_source::answer);
        answer.unwrap_or_else(refusal)
    }
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn count(&mut self) -> Option<usize> {
        let (bytes, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        usize::try_from(u64::from_le_bytes(*bytes)).ok()
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.count()?;
        let (bytes, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(bytes)
    }

    fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes()?).ok()
    }

    fn digest(&mut self) -> Option<ContentHash> {
        parse_digest(self.text()?)
    }

    fn entry(&mut self) -> Option<LibraryEntry<'a>> {
        Some(LibraryEntry {
            root: self.digest()?,
            content: self.bytes()?,
        })
    }

    fn history(&mut self) -> Option<HistoryRow> {
        Some(HistoryRow {
            origin: self.text()?.into(),
            identity: self.text()?.into(),
            version: self.text()?.into(),
            root: self.digest()?,
        })
    }
}

// Guest framing uses u64 lengths and textual digests. Charge the history in
// the worker's representation (u32 lengths, binary digest) before owning text.
fn admit(mut input: Input<'_>, caps: CheckLibraryCaps) -> Result<(), Refusal> {
    let invalid = || Refusal::Rejected("invalid library request or digest".into());
    let limit = || Refusal::Limit(Limit::Input);
    let mut remaining = caps.max_total_content_bytes;
    let mut charge_entry = |input: &mut Input<'_>| -> Result<(), Refusal> {
        let root = input.bytes().ok_or_else(invalid)?;
        if root.len() != 64 {
            return Err(invalid());
        }
        let bytes = input.bytes().ok_or_else(invalid)?.len() as u64;
        if bytes > caps.max_raw_content_bytes {
            return Err(limit());
        }
        remaining = remaining.checked_sub(bytes).ok_or_else(limit)?;
        Ok(())
    };
    charge_entry(&mut input)?;
    let count = input.count().ok_or_else(invalid)?;
    if count >= caps.max_packages {
        return Err(limit());
    }
    for _ in 0..count {
        charge_entry(&mut input)?;
    }
    let rows = input.count().ok_or_else(invalid)?;
    let mut metadata = caps
        .max_history_metadata_bytes
        .checked_sub(4)
        .ok_or_else(limit)?;
    if rows as u64 > metadata / 44 {
        return Err(limit());
    }
    for _ in 0..rows {
        metadata = metadata.checked_sub(44).ok_or_else(limit)?;
        for _ in 0..3 {
            let n = input.bytes().ok_or_else(invalid)?.len();
            if n > u32::MAX as usize {
                return Err(limit());
            }
            metadata = metadata.checked_sub(n as u64).ok_or_else(limit)?;
        }
        if input.bytes().ok_or_else(invalid)?.len() != 64 {
            return Err(invalid());
        }
    }
    if !input.0.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

fn run(
    service: &Service,
    caps: CheckLibraryCaps,
    mut input: Input<'_>,
    cancelled: &AtomicBool,
) -> Option<Result<CheckedLibrary, Refusal>> {
    let head = input.entry()?;
    let count = input.count()?;
    if count >= caps.max_packages {
        return Some(Err(Refusal::Limit(Limit::Input)));
    }
    let closure: Vec<_> = (0..count).map(|_| input.entry()).collect::<Option<_>>()?;
    let rows = input.count()?;
    if rows as u64 > caps.max_history_metadata_bytes / 44 {
        return Some(Err(Refusal::Limit(Limit::Input)));
    }
    let history: Vec<_> = (0..rows).map(|_| input.history()).collect::<Option<_>>()?;
    if !input.0.is_empty() {
        return None;
    }
    Some(crate::check_library::run_cancellable(
        service,
        &CheckLibraryRequest {
            root: head.root,
            content: head.content,
            closure: &closure,
            history: &history,
        },
        caps,
        cancelled,
    ))
}

/// The tag is the private row's result. Text refusals carry UTF-8 in the
/// reply, and success carries the length-delimited fields of CheckedLibrary.
fn check(
    service: &Service,
    caps: CheckLibraryCaps,
    input: &[u8],
    cancelled: &AtomicBool,
) -> (u64, Vec<u8>) {
    match run(service, caps, Input(input), cancelled).unwrap_or_else(|| {
        Err(Refusal::Rejected(
            "invalid library request or digest".into(),
        ))
    }) {
        Ok(checked) => {
            let mut reply = Reply {
                bytes: Vec::new(),
                limit: caps.output_bytes as usize,
            };
            match reply.library(&checked) {
                Ok(()) => (0, reply.bytes),
                Err(reason) => refusal(reason),
            }
        }
        Err(error) => refusal(error),
    }
}

fn refusal(error: Refusal) -> (u64, Vec<u8>) {
    match error {
        Refusal::Rejected(s) => (1, s.into_bytes()),
        Refusal::Unsupported(s) => (2, s.into_bytes()),
        Refusal::Limit(kind) => (
            match kind {
                Limit::Input => 3,
                Limit::Cpu => 4,
                Limit::Wall => 5,
                Limit::Memory => 6,
                Limit::Output => 7,
            },
            vec![],
        ),
        Refusal::Busy => (8, vec![]),
        Refusal::ToolRefusal(s) | Refusal::Unavailable(s) => (9, s.into_bytes()),
        Refusal::Internal(s) => (10, s.into_bytes()),
        Refusal::Minimum { required, running } => {
            let mut reply = Vec::with_capacity(8 + required.len() + running.len());
            for text in [required, running] {
                reply.extend_from_slice(&(text.len() as u32).to_le_bytes());
                reply.extend_from_slice(text.as_bytes());
            }
            (11, reply)
        }
    }
}

struct Reply {
    bytes: Vec<u8>,
    limit: usize,
}

impl Reply {
    fn write(&mut self, data: &[u8]) -> Result<(), Refusal> {
        let size = self
            .bytes
            .len()
            .checked_add(data.len())
            .filter(|n| *n <= self.limit)
            .ok_or(Refusal::Limit(Limit::Output))?;
        if size > self.bytes.capacity() {
            let target = size
                .max(self.bytes.capacity().saturating_mul(2))
                .min(self.limit);
            self.bytes.reserve_exact(target - self.bytes.len());
        }
        self.bytes.extend_from_slice(data);
        Ok(())
    }
    fn count(&mut self, n: usize) -> Result<(), Refusal> {
        self.write(
            &u32::try_from(n)
                .map_err(|_| Refusal::Limit(Limit::Output))?
                .to_le_bytes(),
        )
    }
    fn text(&mut self, s: &str) -> Result<(), Refusal> {
        self.count(s.len())?;
        self.write(s.as_bytes())
    }
    fn optional(&mut self, s: Option<&str>) -> Result<(), Refusal> {
        self.write(&[u8::from(s.is_some())])?;
        if let Some(s) = s {
            self.text(s)?;
        }
        Ok(())
    }
    fn strings<'a>(
        &mut self,
        strings: impl ExactSizeIterator<Item = &'a String>,
    ) -> Result<(), Refusal> {
        self.count(strings.len())?;
        for s in strings {
            self.text(s)?;
        }
        Ok(())
    }

    fn library(&mut self, checked: &CheckedLibrary) -> Result<(), Refusal> {
        self.text(&checked.root)?;
        self.text(&checked.header.identity)?;
        self.text(&checked.header.version)?;
        self.text(&checked.header.min_hirsel)?;
        self.text(&checked.header.charge)?;
        self.count(checked.bindings.len())?;
        for binding in &checked.bindings {
            match binding {
                CheckedBinding::Toolchain { alias, id } => {
                    self.write(&[0])?;
                    self.text(alias)?;
                    self.text(id)?;
                }
                CheckedBinding::Exact {
                    alias,
                    id,
                    tested_root,
                } => {
                    self.write(&[1])?;
                    self.text(alias)?;
                    self.text(id)?;
                    self.text(tested_root)?;
                }
                CheckedBinding::Floor {
                    alias,
                    id,
                    tested_root,
                    bound_version,
                } => {
                    self.write(&[2])?;
                    self.text(alias)?;
                    self.text(id)?;
                    self.text(tested_root)?;
                    self.text(bound_version)?;
                }
            }
        }
        let api = &checked.interface;
        self.write(&api.version.to_le_bytes())?;
        self.text(&api.package.name)?;
        self.text(&api.package.version)?;
        self.count(api.modules.len())?;
        for module in &api.modules {
            self.strings(module.path.iter())?;
            self.write(&[u8::from(module.extends_core)])?;
            self.count(module.items.len())?;
            for item in &module.items {
                self.text(&item.definition)?;
                self.text(&item.name)?;
                self.text(&item.kind)?;
                self.text(&item.signature)?;
                self.optional(item.doc.as_deref())?;
            }
        }
        let card = &checked.authority;
        self.count(card.carried.len())?;
        for (name, row) in &card.carried {
            self.text(name)?;
            self.strings(row.takes.iter())?;
            self.strings(row.returns.iter())?;
        }
        self.count(card.reached.len())?;
        for (name, row) in &card.reached {
            self.text(name)?;
            self.strings(row.kinds.iter())?;
            self.strings(row.operations.iter())?;
            self.strings(row.provided.iter())?;
            self.strings(row.contained.iter())?;
            self.optional(row.unresolved.as_deref())?;
        }
        match &card.verdict {
            AuthorityVerdict::Status(s) => self.write(&[match s.as_str() {
                "pure" => 0,
                "conditional" => 1,
                "unknown" => 2,
                _ => {
                    return Err(Refusal::Internal(
                        "invalid compiler authority verdict".into(),
                    ));
                }
            }])?,
            AuthorityVerdict::Kinds(kinds) => {
                self.write(&[3])?;
                self.strings(kinds.iter())?;
            }
        }
        self.text(&checked.facts_digest)?;
        self.count(checked.facts_bytes.len())?;
        self.write(&checked.facts_bytes)?;
        self.text(&checked.compiler_id)?;
        Ok(())
    }
}
