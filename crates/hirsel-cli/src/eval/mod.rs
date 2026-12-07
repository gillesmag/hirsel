//! `hirsel eval`: check and run a Hirsel expression or module on the pure
//! evaluator, optionally bound to a live `hirsel dev` session's warm compiler
//! worker and read-only Store (`DeskHost`).
pub(crate) mod desk_frame;
pub(crate) mod desk_host;
pub(crate) mod render;

use crate::launcher::session::DeskTarget;
use desk_host::{
    DESK_EXCHANGE_DEF, DeskHost, DeskState, DeskTransport, DevDeskTransport, desk_package,
    schema_module_source,
};
use hirsel_cli_args::{EvalOption as Opt, Request};
use hirsel_core_driver::validation::EvaluateRefused;
use hirsel_core_driver::{
    CheckProduct, CheckRequest, CoreImage, Driver, LibraryInput, Meter, PackageProduct,
    dev_build::{Build, Session},
};
use hirsel_core_eval::eval_host::{EvalStatus, run_eval};
use hirsel_core_ids::{CompilerIdentity, DefPath, PackageId};
use hirsel_core_resolve::{CapturedSource, CorpusManifest, ModuleSource, PackageManifest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

const DEFAULT_STEPS: u64 = 50_000_000;
const DEFAULT_BYTES: u64 = 64 << 20;
const DEFAULT_ROWS: u64 = 100_000;
const DEFAULT_READ_BYTES: u64 = 64 << 20;
const DEFAULT_ACTIVATIONS: usize = 64;

const EVAL_MODULE: &str = "__hirsel_eval";
const EVAL_ENTRY: &str = "__eval_main";
const EVAL_SINK: &str = "__eval_sink";

/// Serialized eval request shared by CLI, `dev_control`, `--dev-build-worker`, and LSP.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalWireRequest {
    pub(crate) source: String,
    pub(crate) is_module: bool,
    pub(crate) in_package: Option<String>,
    pub(crate) dev_dir: Option<String>,
    pub(crate) at_selector: Option<String>,
    pub(crate) step_limit: u64,
    pub(crate) byte_limit: u64,
    pub(crate) row_limit: u64,
    pub(crate) read_limit: u64,
    pub(crate) trace: bool,
    pub(crate) libraries: Option<String>,
}

impl Default for EvalWireRequest {
    fn default() -> Self {
        Self {
            source: String::new(),
            is_module: false,
            in_package: None,
            dev_dir: None,
            at_selector: None,
            step_limit: DEFAULT_STEPS,
            byte_limit: DEFAULT_BYTES,
            row_limit: DEFAULT_ROWS,
            read_limit: DEFAULT_READ_BYTES,
            trace: false,
            libraries: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalDiagnostic {
    pub(crate) rule: String,
    pub(crate) message: String,
    pub(crate) file: Option<String>,
    pub(crate) line: Option<usize>,
    pub(crate) column: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalReceipt {
    pub(crate) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cap: Option<String>,
    pub(crate) steps: u64,
    pub(crate) peak_bytes: u64,
    pub(crate) rows_read: u64,
    pub(crate) bytes_read: u64,
    pub(crate) exchanges: u64,
    pub(crate) check_ms: f64,
    pub(crate) eval_ms: f64,
    pub(crate) warm: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalWireReply {
    pub(crate) exit_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) json: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) diagnostics: Vec<EvalDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) causes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) trace: Vec<String>,
    pub(crate) receipt: EvalReceipt,
}

impl EvalWireReply {
    fn error_reply(exit_code: i32, message: impl Into<String>, rule: &str) -> Self {
        Self {
            exit_code,
            value: None,
            json: None,
            diagnostics: vec![EvalDiagnostic {
                rule: rule.into(),
                message: message.into(),
                file: None,
                line: None,
                column: None,
            }],
            causes: Vec::new(),
            trace: Vec::new(),
            receipt: EvalReceipt {
                status: "diagnostics".into(),
                cap: None,
                steps: 0,
                peak_bytes: 0,
                rows_read: 0,
                bytes_read: 0,
                exchanges: 0,
                check_ms: 0.0,
                eval_ms: 0.0,
                warm: false,
                notes: Vec::new(),
            },
        }
    }
}

/// Process-wide cached bundled `std` image for standalone/resident `hirsel eval`.
fn cached_std_image(compiler: CompilerIdentity) -> Result<(Arc<CoreImage>, bool), String> {
    static CACHE: OnceLock<Mutex<Option<(CompilerIdentity, Arc<CoreImage>)>>> = OnceLock::new();
    let slot = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap();
    if let Some((id, image)) = guard.as_ref()
        && *id == compiler
    {
        return Ok((Arc::clone(image), true));
    }
    let store = std::env::temp_dir().join(format!("hirsel-eval-std-{}", std::process::id()));
    let image = PackageProduct::bundled_std(compiler, &store, &mut Meter::new(false))
        .map_err(|e| e.to_string())?
        .image;
    *guard = Some((compiler, Arc::clone(&image)));
    Ok((image, false))
}

fn parse_u64_flag(name: &str, text: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let val = text
        .parse::<u64>()
        .map_err(|_| format!("{name} expects a positive integer, got `{text}`"))?;
    if val == 0 {
        return Err(format!("{name} must be at least 1").into());
    }
    Ok(val)
}

fn parse_dev_target(selector: Option<&str>) -> Result<DeskTarget, String> {
    let Some(text) = selector else {
        return Ok(DeskTarget::Latest);
    };
    if text == "latest" {
        return Ok(DeskTarget::Latest);
    }
    if let Some(rest) = text.strip_prefix("version:") {
        if let Some((b, v)) = rest.split_once(',') {
            let branch = b
                .parse::<u32>()
                .map_err(|_| format!("invalid selector `{text}`"))?;
            let ver = v
                .parse::<u64>()
                .map_err(|_| format!("invalid selector `{text}`"))?;
            return Ok(DeskTarget::Version(branch, ver));
        }
        let ver = rest
            .parse::<u64>()
            .map_err(|_| format!("invalid selector `{text}`"))?;
        return Ok(DeskTarget::Version(0, ver));
    }
    if let Some(rest) = text.strip_prefix("at:")
        && let Some((b, ms)) = rest.split_once(',')
    {
        let branch = b
            .parse::<u32>()
            .map_err(|_| format!("invalid selector `{text}`"))?;
        let millis = ms
            .parse::<u64>()
            .map_err(|_| format!("invalid selector `{text}`"))?;
        return Ok(DeskTarget::At(branch, millis));
    }
    Err(format!(
        "unsupported --at selector `{text}`; expected latest, version:[BRANCH,]V or at:BRANCH,MS"
    ))
}

/// CLI entrypoint for `hirsel eval`.
pub(crate) fn run(
    compiler: CompilerIdentity,
    request: Request<Opt>,
) -> Result<i32, Box<dyn std::error::Error>> {
    let Some(input) = request.positional else {
        return Err("hirsel eval requires an expression, FILE.hirsel, or -".into());
    };
    let mut wire = EvalWireRequest::default();
    let mut use_dev = false;
    let mut store_source: Option<String> = None;
    let mut json_output = false;

    for opt in request.options {
        match opt {
            Opt::EvalDev => use_dev = true,
            Opt::InPackage(dir) => wire.in_package = Some(dir),
            Opt::EvalStore(src) => store_source = Some(src),
            Opt::DeskAt(sel) => wire.at_selector = Some(sel),
            Opt::StepLimit(n) => wire.step_limit = parse_u64_flag("--step-limit", &n)?,
            Opt::ByteLimit(n) => wire.byte_limit = parse_u64_flag("--byte-limit", &n)?,
            Opt::RowLimit(n) => wire.row_limit = parse_u64_flag("--row-limit", &n)?,
            Opt::ReadLimit(n) => wire.read_limit = parse_u64_flag("--read-limit", &n)?,
            Opt::EvalTrace => wire.trace = true,
            Opt::Libraries(root) => wire.libraries = Some(root),
            Opt::Json => json_output = true,
        }
    }

    if input == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        wire.source = buf;
        wire.is_module = true;
    } else if input.ends_with(".hirsel") && Path::new(&input).is_file() {
        wire.source = std::fs::read_to_string(&input)?;
        wire.is_module = true;
    } else {
        wire.source = input;
        wire.is_module = false;
    }

    if let Some(src) = &store_source {
        if src == "dev" {
            use_dev = true;
            wire.dev_dir = Some(wire.in_package.clone().unwrap_or_else(|| ".".into()));
        } else if let Some(dir) = src.strip_prefix("dev:") {
            use_dev = true;
            let chosen = if dir.is_empty() { "." } else { dir };
            wire.dev_dir = Some(chosen.to_owned());
        } else {
            return Err(format!("eval --store currently supports dev[:DIR]; got `{src}`").into());
        }
    } else if use_dev {
        wire.dev_dir = Some(wire.in_package.clone().unwrap_or_else(|| ".".into()));
    }

    if let Some(dir) = &wire.in_package {
        wire.in_package = Some(
            std::fs::canonicalize(dir)
                .map_err(|e| format!("invalid --in-package `{dir}`: {e}"))?
                .to_string_lossy()
                .into_owned(),
        );
    }
    if let Some(dir) = &wire.dev_dir {
        let canon = std::fs::canonicalize(dir)
            .map_err(|e| format!("invalid dev directory `{dir}`: {e}"))?;
        wire.dev_dir = Some(canon.to_string_lossy().into_owned());
        if wire.in_package.is_none() {
            wire.in_package = wire.dev_dir.clone();
        }
    }

    let reply = if use_dev {
        let dev_dir = wire.dev_dir.as_deref().unwrap_or(".");
        crate::request::launch::dev::control::eval_on_dev(Path::new(dev_dir), &wire)
            .map_err(|why| format!("eval --dev: {why}"))?
    } else {
        execute_standalone(compiler, &wire)
    };

    render_cli_reply(&reply, json_output);
    Ok(reply.exit_code)
}

fn render_cli_reply(reply: &EvalWireReply, json_output: bool) {
    if json_output {
        println!(
            "{}",
            serde_json::to_string(reply).expect("eval reply serializes")
        );
        return;
    }
    if !reply.diagnostics.is_empty() {
        for diag in &reply.diagnostics {
            let loc = match (&diag.file, diag.line, diag.column) {
                (Some(f), Some(l), Some(c)) => format!("{f}:{l}:{c}: "),
                (Some(f), Some(l), None) => format!("{f}:{l}: "),
                (Some(f), None, None) => format!("{f}: "),
                _ => String::new(),
            };
            if diag.rule.is_empty() {
                eprintln!("error: {loc}{}", diag.message);
            } else {
                eprintln!("error[{}]: {loc}{}", diag.rule, diag.message);
            }
        }
        return;
    }
    if let Some(val) = &reply.value {
        println!("{val}");
    }
    for line in &reply.trace {
        eprintln!("trace: {line}");
    }
    if !reply.causes.is_empty() {
        eprintln!("failed: {}", reply.causes.join(" -> "));
    }
    if let Some(cap) = &reply.receipt.cap {
        eprintln!(
            "capped {cap} ({} steps, {} rows, {} bytes)",
            reply.receipt.steps, reply.receipt.rows_read, reply.receipt.bytes_read
        );
    }
}

/// Execute inside `--dev-build-worker`, reusing `session`'s cached `CoreImage`,
/// `PackageCache`, and `WorkspaceCache` WITHOUT touching `session.place_link`,
/// `bodies`, `signatures`, `rows`, `headers`, or `declared`.
pub(crate) fn execute_warm(
    compiler: CompilerIdentity,
    session: &mut Session,
    req: &EvalWireRequest,
) -> EvalWireReply {
    let mut build = Build::new(session, None);
    let installed = hirsel_host_tools::compiler_executable()
        .ok()
        .and_then(|exe| {
            hirsel_core_driver::installation::Installed::discover(&exe)
                .ok()
                .flatten()
        });
    let image = if req.libraries.is_none() {
        match installed.as_ref().and_then(|inst| {
            build
                .installed_product(inst, compiler, "std")
                .ok()
                .flatten()
        }) {
            Some(img) => Ok((img, true)),
            None => cached_std_image(compiler),
        }
    } else {
        Err(String::new())
    };
    let (std_image, warm) = match image {
        Ok((img, w)) => (Some(img), w),
        Err(_) => (None, true),
    };
    let mut driver = Driver::new(compiler);
    let mut dev_transport = req.dev_dir.as_ref().map(|dir| DevDeskTransport {
        directory: dir.clone(),
    });
    let transport: Option<&mut dyn DeskTransport> =
        dev_transport.as_mut().map(|t| t as &mut dyn DeskTransport);
    execute_with_driver(
        &mut driver,
        std_image,
        warm,
        req,
        &BTreeMap::new(),
        transport,
        None,
    )
}

/// Standalone execution (also runs inside the `residentT4` daemon when routed).
pub(crate) fn execute_standalone(
    compiler: CompilerIdentity,
    req: &EvalWireRequest,
) -> EvalWireReply {
    let (std_image, warm) = if req.libraries.is_none() {
        match cached_std_image(compiler) {
            Ok((img, w)) => (Some(img), w),
            Err(e) => return EvalWireReply::error_reply(1, e, "EVAL"),
        }
    } else {
        (None, false)
    };
    let mut driver = Driver::new(compiler);
    let mut dev_transport = req.dev_dir.as_ref().map(|dir| DevDeskTransport {
        directory: dir.clone(),
    });
    let transport: Option<&mut dyn DeskTransport> =
        dev_transport.as_mut().map(|t| t as &mut dyn DeskTransport);
    execute_with_driver(
        &mut driver,
        std_image,
        warm,
        req,
        &BTreeMap::new(),
        transport,
        None,
    )
}

/// Evaluate a pure expression or watch comment inside an active LSP `EditorSession`.
pub(crate) fn eval_in_editor(
    driver: &mut Driver,
    std_image: Option<&Arc<CoreImage>>,
    package_dir: Option<&Path>,
    overlays: &BTreeMap<PathBuf, Vec<u8>>,
    store_dir: &Path,
    expr: &str,
) -> EvalWireReply {
    let req = EvalWireRequest {
        source: expr.to_owned(),
        is_module: false,
        in_package: package_dir.map(|p| p.to_string_lossy().into_owned()),
        step_limit: 2_000_000,
        byte_limit: 16 << 20,
        ..EvalWireRequest::default()
    };
    execute_with_driver(
        driver,
        std_image.cloned(),
        std_image.is_some(),
        &req,
        overlays,
        None,
        Some(store_dir),
    )
}

/// Core check + admit + run implementation, shared by CLI, warm worker, LSP, and tests.
pub(crate) fn execute_with_driver(
    driver: &mut Driver,
    std_image: Option<Arc<CoreImage>>,
    warm: bool,
    req: &EvalWireRequest,
    overlays: &BTreeMap<PathBuf, Vec<u8>>,
    transport: Option<&mut dyn DeskTransport>,
    store_dir: Option<&Path>,
) -> EvalWireReply {
    let check_started = Instant::now();
    let target_boundary = match parse_dev_target(req.at_selector.as_deref()) {
        Ok(t) => t,
        Err(msg) => return EvalWireReply::error_reply(1, msg, "EVAL"),
    };
    let mut desk_state = transport
        .map(|t| DeskState::new(t, target_boundary, req.row_limit, req.read_limit, req.trace));
    let catalog_collections = if let Some(desk) = desk_state.as_mut() {
        match desk.fetch_catalog() {
            Ok(cols) => Some(cols),
            Err(err) => return EvalWireReply::error_reply(1, err, "DESK"),
        }
    } else {
        None
    };

    let has_desk = desk_state.is_some();
    let (mut check_request, entry_def, sink_def, _temp_store) = match build_check_request(
        req,
        has_desk,
        catalog_collections.as_deref(),
        overlays,
        store_dir,
    ) {
        Ok(built) => built,
        Err(err) => return EvalWireReply::error_reply(1, err, "EVAL"),
    };

    if let Some(image) = std_image
        && req.libraries.is_none()
    {
        let _ = check_request.use_image(image);
    }

    let product = match driver.check(check_request, &mut Meter::new(false)) {
        Ok(product) => product,
        Err(error) => {
            if let Some(rejected) = error
                .get_ref()
                .and_then(|e| e.downcast_ref::<hirsel_core_driver::checked::RejectedCheck>())
            {
                return diagnostics_reply(&rejected.product, check_started, warm);
            }
            return EvalWireReply::error_reply(1, error.to_string(), "EVAL");
        }
    };
    if !product.accepted() {
        return diagnostics_reply(&product, check_started, warm);
    }

    let sink_str = sink_def.to_string();
    let mut allowed: Vec<&str> = vec![sink_str.as_str()];
    if has_desk {
        allowed.push(DESK_EXCHANGE_DEF);
    }
    let host_target = hirsel_core_driver::host::HOST_TARGET.into();
    let (module, entry_func) = match product.eval_code(&entry_def, host_target, &allowed) {
        Ok(pair) => pair,
        Err(EvaluateRefused::Code(cause)) => {
            return EvalWireReply::error_reply(1, format!("eval refused: {cause}"), "EVAL-ADMIT");
        }
        Err(EvaluateRefused::Unbuilt(why)) => {
            return EvalWireReply::error_reply(1, why, "EVAL");
        }
    };
    let check_ms = check_started.elapsed().as_secs_f64() * 1000.0;

    let eval_started = Instant::now();
    let mut host = match desk_state {
        Some(desk) => DeskHost::with_desk(sink_def, desk),
        None => DeskHost::pure(sink_def),
    };
    let outcome = run_eval(
        module,
        entry_func,
        req.step_limit,
        req.byte_limit,
        DEFAULT_ACTIVATIONS,
        &mut host,
    );
    let eval_ms = eval_started.elapsed().as_secs_f64() * 1000.0;

    let (rows_read, bytes_read, exchanges, serial_gets, desk_cap, trace) = match host.desk {
        Some(desk) => (
            desk.rows_read,
            desk.bytes_read,
            desk.exchanges,
            desk.serial_gets,
            desk.capped,
            desk.trace,
        ),
        None => (0, 0, 0, 0, None, Vec::new()),
    };
    let mut notes = Vec::new();
    if serial_gets > 64 {
        notes.push(format!("serial gets: {serial_gets}; use desk.get_many_raw"));
    }

    match outcome.status {
        EvalStatus::Returned => {
            let (value, json_val) = host.captured.unwrap_or_else(|| ("()".into(), Value::Null));
            EvalWireReply {
                exit_code: 0,
                value: Some(value),
                json: Some(json_val),
                diagnostics: Vec::new(),
                causes: Vec::new(),
                trace,
                receipt: EvalReceipt {
                    status: "complete".into(),
                    cap: None,
                    steps: outcome.steps,
                    peak_bytes: outcome.peak_bytes,
                    rows_read,
                    bytes_read,
                    exchanges,
                    check_ms,
                    eval_ms,
                    warm,
                    notes,
                },
            }
        }
        EvalStatus::OutOfTime
        | EvalStatus::Capacity
        | EvalStatus::Activations
        | EvalStatus::HostMemory => {
            let cap_name = desk_cap.unwrap_or(match outcome.status {
                EvalStatus::OutOfTime => "step-limit",
                EvalStatus::Capacity => "byte-limit",
                EvalStatus::Activations => "activations",
                EvalStatus::HostMemory => "host-memory",
                _ => "limit",
            });
            EvalWireReply {
                exit_code: 3,
                value: None,
                json: None,
                diagnostics: Vec::new(),
                causes: Vec::new(),
                trace,
                receipt: EvalReceipt {
                    status: format!("capped {cap_name}"),
                    cap: Some(cap_name.into()),
                    steps: outcome.steps,
                    peak_bytes: outcome.peak_bytes,
                    rows_read,
                    bytes_read,
                    exchanges,
                    check_ms,
                    eval_ms,
                    warm,
                    notes,
                },
            }
        }
        EvalStatus::Failed(causes) => EvalWireReply {
            exit_code: 2,
            value: None,
            json: None,
            diagnostics: Vec::new(),
            causes,
            trace,
            receipt: EvalReceipt {
                status: "failed".into(),
                cap: None,
                steps: outcome.steps,
                peak_bytes: outcome.peak_bytes,
                rows_read,
                bytes_read,
                exchanges,
                check_ms,
                eval_ms,
                warm,
                notes,
            },
        },
        EvalStatus::Stopped(stop) => EvalWireReply {
            exit_code: 2,
            value: None,
            json: None,
            diagnostics: Vec::new(),
            causes: vec![format!("stopped: {stop:?}")],
            trace,
            receipt: EvalReceipt {
                status: "stopped".into(),
                cap: None,
                steps: outcome.steps,
                peak_bytes: outcome.peak_bytes,
                rows_read,
                bytes_read,
                exchanges,
                check_ms,
                eval_ms,
                warm,
                notes,
            },
        },
    }
}

fn diagnostics_reply(product: &CheckProduct, started: Instant, warm: bool) -> EvalWireReply {
    let mut diagnostics = Vec::new();
    if let Ok(list) = product.machine_diagnostics() {
        for d in list {
            let (file, line, column) = d
                .primary
                .as_ref()
                .map(|site| (Some(site.module.clone()), site.line, site.column))
                .unwrap_or((None, None, None));
            diagnostics.push(EvalDiagnostic {
                rule: d.rule.unwrap_or_default(),
                message: d.message,
                file,
                line,
                column,
            });
        }
    }
    if diagnostics.is_empty()
        && let Ok(list) = product.machine_resources()
    {
        for d in list {
            diagnostics.push(EvalDiagnostic {
                rule: "PROG-6".into(),
                message: d.message,
                file: d.primary.as_ref().map(|s| s.module.clone()),
                line: d.primary.as_ref().and_then(|s| s.line),
                column: d.primary.as_ref().and_then(|s| s.column),
            });
        }
    }
    if diagnostics.is_empty() {
        diagnostics.push(EvalDiagnostic {
            rule: "EVAL".into(),
            message: "the compiler refused the eval source".into(),
            file: None,
            line: None,
            column: None,
        });
    }
    EvalWireReply {
        exit_code: 1,
        value: None,
        json: None,
        diagnostics,
        causes: Vec::new(),
        trace: Vec::new(),
        receipt: EvalReceipt {
            status: "diagnostics".into(),
            cap: None,
            steps: 0,
            peak_bytes: 0,
            rows_read: 0,
            bytes_read: 0,
            exchanges: 0,
            check_ms: started.elapsed().as_secs_f64() * 1000.0,
            eval_ms: 0.0,
            warm,
            notes: Vec::new(),
        },
    }
}

fn build_check_request(
    req: &EvalWireRequest,
    has_desk: bool,
    collections: Option<&[desk_frame::Collection]>,
    overlays: &BTreeMap<PathBuf, Vec<u8>>,
    store_dir: Option<&Path>,
) -> Result<(CheckRequest, DefPath, DefPath, Option<tempfile::TempDir>), String> {
    let (temp_store, store_path) = match store_dir {
        Some(dir) => (None, dir.to_path_buf()),
        None => {
            let td = tempfile::tempdir().map_err(|e| e.to_string())?;
            let path = td.path().to_path_buf();
            (Some(td), path)
        }
    };
    let libraries = req.libraries.as_deref().map(Path::new);
    let (mut check_req, head_pkg) = if let Some(dir) = &req.in_package {
        let app = hirsel_pkg::package_resolve::open_directory(
            Path::new(dir),
            libraries,
            hirsel_core_driver::installation::installed_packages,
        )
        .map_err(|e| e.to_string())?;
        let head_id = app.package.package.clone();
        let mut cr =
            CheckRequest::from_app(app, libraries, &store_path).map_err(|e| e.to_string())?;
        cr.entry = None;
        // Apply any unsaved LSP document overlays onto captured package sources.
        if !overlays.is_empty() {
            for pkg in &mut cr.inputs.packages {
                for src in &mut pkg.sources {
                    if let Some(bytes) = overlays.get(&src.file) {
                        src.captured = Some(CapturedSource {
                            on_disk: false,
                            bytes: bytes.clone().into(),
                            name: src
                                .file
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned()),
                            test: false,
                        });
                    }
                }
            }
        }
        (cr, head_id)
    } else {
        let core = match libraries {
            Some(root) => PackageManifest::directory(
                &root.join("core"),
                hirsel_core_driver::package("core"),
                true,
            )
            .map_err(|e| e.to_string())?,
            None => PackageProduct::bundled_manifest(Path::new("core/core")),
        };
        let std = match libraries {
            Some(root) => CheckRequest::source_std(&root.join("std")).map_err(|e| e.to_string())?,
            None => PackageProduct::bundled_std_manifest(Path::new("core/std")),
        };
        let head_id = PackageId::v1("local/eval");
        let head = PackageManifest {
            package: head_id.clone(),
            sources: Vec::new(),
            dependencies: vec![
                hirsel_core_driver::package("core"),
                hirsel_core_driver::package("std"),
            ],
            namespace: None,
            toolchain: false,
        };
        (
            CheckRequest {
                inputs: CorpusManifest {
                    core: hirsel_core_driver::package("core"),
                    packages: vec![core, std, head],
                },
                store: store_path,
                library: LibraryInput::Sources,
                entry: None,
                manifest: None,
            },
            head_id,
        )
    };

    if has_desk {
        let desk_id = PackageId::v1("desk");
        let insert_at = check_req.inputs.packages.len().saturating_sub(1);
        check_req.inputs.packages.insert(insert_at, desk_package());
        if let Some(head) = check_req.inputs.packages.last_mut() {
            if !head.dependencies.contains(&desk_id) {
                head.dependencies.push(desk_id.clone());
            }
            if let Some(ns) = head.namespace.as_mut() {
                ns.aliases.insert("desk".into(), desk_id);
            }
            if let Some(cols) = collections {
                let schema_src = schema_module_source(cols);
                head.sources.push(ModuleSource {
                    file: PathBuf::from("__hirsel_eval_schema.hirsel"),
                    package_path: None,
                    modules: vec!["schema".into()],
                    signatures: false,
                    foreign: None,
                    captured: Some(CapturedSource {
                        on_disk: false,
                        bytes: schema_src.into_bytes().into(),
                        name: Some("schema.hirsel".into()),
                        test: false,
                    }),
                });
            }
        }
    }

    let wrapper = build_wrapper_source(&req.source, req.is_module, has_desk);
    if let Some(head) = check_req.inputs.packages.last_mut() {
        head.sources.push(ModuleSource {
            file: PathBuf::from(format!("{EVAL_MODULE}.hirsel")),
            package_path: None,
            modules: vec![EVAL_MODULE.into()],
            signatures: true,
            foreign: None,
            captured: Some(CapturedSource {
                on_disk: false,
                bytes: wrapper.into_bytes().into(),
                name: Some("<expr>".into()),
                test: false,
            }),
        });
    }

    let entry_def = DefPath::from_full(&format!(
        "{}@{}/{EVAL_MODULE}/{EVAL_ENTRY}",
        head_pkg.name, head_pkg.version
    ))
    .ok_or_else(|| "failed to build eval entry path".to_owned())?;
    let sink_def = DefPath::from_full(&format!(
        "{}@{}/{EVAL_MODULE}/{EVAL_SINK}",
        head_pkg.name, head_pkg.version
    ))
    .ok_or_else(|| "failed to build eval sink path".to_owned())?;

    Ok((check_req, entry_def, sink_def, temp_store))
}

fn build_wrapper_source(source: &str, is_module: bool, has_desk: bool) -> String {
    if is_module {
        let call = if has_desk {
            "main(desk.Db(id: 0u64))"
        } else {
            "main()"
        };
        format!(
            "pub fn {EVAL_SINK}[T](_value: T) {{}}\n{source}\npub fn {EVAL_ENTRY}() {{\n    {EVAL_SINK}({call})\n}}\n"
        )
    } else if has_desk {
        format!(
            "pub fn {EVAL_SINK}[T](_value: T) {{}}\npub fn {EVAL_ENTRY}() {{\n    let db = desk.Db(id: 0u64)\n    let _ = db.id\n    {EVAL_SINK}({{\n{source}\n    }})\n}}\n"
        )
    } else {
        format!(
            "pub fn {EVAL_SINK}[T](_value: T) {{}}\npub fn {EVAL_ENTRY}() {{\n    {EVAL_SINK}({{\n{source}\n    }})\n}}\n"
        )
    }
}

/// JSON helper for LSP `hirsel/eval` responses.
pub(crate) fn reply_to_lsp_json(reply: &EvalWireReply) -> Value {
    json!({
        "status": reply.receipt.status,
        "exitCode": reply.exit_code,
        "value": reply.value,
        "json": reply.json,
        "diagnostics": reply.diagnostics,
        "causes": reply.causes,
        "trace": reply.trace,
        "receipt": reply.receipt,
    })
}

#[cfg(test)]
mod eval_tests;
