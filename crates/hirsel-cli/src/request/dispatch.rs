use super::output::admit_target;
use super::*;
use hirsel_cli_args::{ExplainOption, FmtOption, Invocation, NewOption};
#[path = "compute.rs"]
mod compute;
#[path = "envelope.rs"]
mod envelope;
#[path = "internal.rs"]
mod internal;
#[path = "workspace.rs"]
mod workspace;
use envelope::{error_to_envelope, structured_execution};
use launch::dev::compiler;

#[path = "../check_library.rs"]
mod check_library;
#[path = "../compile_module.rs"]
mod compile_module;
use hirsel_pkg::read_source;

fn compiler_worker(compiler: hirsel_core_ids::CompilerIdentity, args: &[String]) -> Option<i32> {
    let [arg] = args else { return None };
    match arg.as_str() {
        compiler::WORKER => Some(compiler::run_worker(compiler)),
        hirsel_compiler::grant::module::WORKER => Some(compile_module::run_worker(compiler)),
        hirsel_compiler::grant::module::EVALUATE_WORKER => {
            Some(compile_module::run_evaluate_worker(compiler))
        }
        check_library::WORKER_ARG => Some(check_library::run_worker(compiler)),
        hirsel_compiler::read_source::WORKER_ARG => Some(read_source::run_worker()),
        hirsel_compiler::PUBLICATION_WORKER => {
            Some(hirsel_core_driver::native::recipe_build::run_publication_worker(compiler))
        }
        _ => None,
    }
}

pub(super) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    mut args: Vec<String>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    launch::running(None);
    if let Some(worker) = compiler_worker(compiler, &args) {
        return conclude(Outcome::Exit(worker));
    }
    let sdk_describe = args
        .first()
        .is_some_and(|arg| arg == crate::sdk_command::BUILD_DESCRIBE);
    if sdk_describe {
        args[0] = "build".into();
    }
    if let Some(outcome) = internal::try_run(compiler, &args)? {
        return conclude(outcome);
    }
    let json = args
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--json");
    if args.first().is_some_and(|arg| arg == "--json") {
        let end = args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(args.len());
        args[..end].rotate_left(1);
    }
    if let [flag, _, namespace, command, ..] = args.as_slice()
        && flag == "-C"
        && namespace == "cache"
        && command == "info"
    {
        args.rotate_left(2);
    }
    launch::running(Some(&args));
    let parsed = hirsel_cli_args::parse_detailed(args.iter().cloned());
    let action = match parsed {
        Ok(action) => action,
        Err(error) => {
            use hirsel_cli_args::ParseError;
            let json = hirsel_cli_args::render::detect_json_invocation(&args).is_some();
            let name = hirsel_cli_args::command_path(&args);
            if matches!(name, "version" | "upgrade") {
                return conclude(Outcome::Exit(crate::operator_cli::upgrade::invalid_parse(
                    name, &args, error, json,
                )));
            }
            if matches!(name, "add" | "update" | "remove") {
                let plan = args
                    .iter()
                    .skip(1)
                    .take_while(|arg| *arg != "--")
                    .any(|arg| arg == "--plan");
                return conclude(Outcome::Exit(hirsel_cli_package::receipt::invalid(
                    name.to_owned(),
                    plan,
                    json,
                    error.into_detail(),
                )));
            }
            if name == "logs" {
                let duplicate = matches!(error, ParseError::Duplicate { .. });
                return conclude(Outcome::Exit(operator_cli::observe::invalid_logs(
                    duplicate,
                )));
            }
            if let ParseError::Duplicate { option, .. } = &error
                && name.starts_with("lean ")
            {
                let label = match *option {
                    "--inputs" => "Inputs",
                    "--store" => "Store",
                    "-o" => "Output",
                    "--target" => "Target",
                    _ => return Err(format!("invalid option for {name}").into()),
                };
                return Err(format!("option {label} must be given only once").into());
            }
            return conclude(Outcome::Exit(hirsel_cli_output::invalid_parse(
                name, error, json,
            )));
        }
    };
    let invocation = match action {
        hirsel_cli_args::Action::Help(help) => {
            return conclude(Outcome::Exit(hirsel_cli_output::schema_help(help, json)));
        }
        hirsel_cli_args::Action::Version => {
            crate::request::environment::print_version(compiler)?;
            return conclude(Outcome::Exit(0));
        }
        hirsel_cli_args::Action::Invoke(invocation) => invocation,
    };
    match invocation {
        Invocation::ComputeParity(request) => {
            conclude(Outcome::Exit(compute::parity(compiler, request)?))
        }
        Invocation::Version(request) => conclude(Outcome::Exit(
            crate::operator_cli::upgrade::version(compiler, request),
        )),
        Invocation::Upgrade(request) => conclude(Outcome::Exit(
            crate::operator_cli::upgrade::upgrade(request),
        )),
        Invocation::Toolchain(request) => conclude(Outcome::Exit(hirsel_cli_output::invalid(
            request.command.name,
            "invoke the public hirsel launcher to manage toolchains".into(),
            json,
        ))),
        Invocation::SettingsDescribe(request) => {
            match request.positional.as_deref() {
                None => {
                    print!("{}", include_str!("../../../../docs/operator-settings.md"));
                    print!("\n{}", crate::launch_settings::reference());
                }
                Some("launch") => print!("{}", crate::launch_settings::reference()),
                Some(other) => return Err(format!("unknown settings owner: {other}").into()),
            }
            conclude(Outcome::Exit(0))
        }
        Invocation::OpInspect(request) => conclude(Outcome::Exit(operator_cli::inspect(request))),
        Invocation::OpGet(request) => conclude(Outcome::Exit(operator_cli::finite::get(request))),
        Invocation::Help(request) => conclude(Outcome::Exit(hirsel_cli_output::help(request))),
        Invocation::Attach(request) => {
            conclude(crate::prof_command::attach(request).map(|()| Outcome::Exit(0))?)
        }
        Invocation::ProfileExport(request) => {
            conclude(crate::prof_command::export(request).map(|()| Outcome::Exit(0))?)
        }
        Invocation::ProfileQuery(request) => {
            conclude(crate::prof_command::query(request).map(|()| Outcome::Exit(0))?)
        }
        Invocation::Symbolize(request) => {
            crate::prof_command::symbolize(request.positional.as_deref(), &request.arguments)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Coverage(request) => conclude(crate::coverage::run(request)?),
        Invocation::Lean(request) => {
            conclude(lean::run(compiler, request).map(|()| Outcome::Exit(0))?)
        }
        Invocation::RegistryKeygen(request) => conclude(Outcome::Exit(
            hirsel_cli_package::registry_publish::keygen::run(request),
        )),
        Invocation::RegistryAdmin(request) => {
            let command_name = request.command.name;
            let dry_run = request
                .options
                .contains(&hirsel_cli_args::RegistryAdminOption::RegistryDryRun);
            conclude(Outcome::Exit(
                hirsel_cli_package::registry_publish::contract::render(
                    command_name,
                    hirsel_cli_args::default_contract(command_name),
                    dry_run,
                    json,
                    hirsel_cli_package::registry_publish::admin::run(request),
                ),
            ))
        }
        Invocation::Publish(request) => {
            let dry_run = request
                .options
                .contains(&hirsel_cli_args::PublishOption::RegistryDryRun);
            conclude(Outcome::Exit(
                hirsel_cli_package::registry_publish::contract::render(
                    "publish",
                    hirsel_cli_args::default_contract("publish"),
                    dry_run,
                    json,
                    hirsel_cli_package::registry_publish::run(
                        request,
                        |resolution, id, libraries, scratch| {
                            check_registry_member(compiler, resolution, id, libraries, scratch)
                        },
                    ),
                ),
            ))
        }
        Invocation::Add(request) => conclude(Outcome::Exit(hirsel_cli_package::package_add::run(
            compiler, request,
        )?)),
        Invocation::Update(request) => conclude(Outcome::Exit(
            hirsel_cli_package::package_update::run(compiler, request)?,
        )),
        Invocation::Remove(request) => conclude(Outcome::Exit(
            hirsel_cli_package::package_update::remove::run(compiler, request)?,
        )),
        Invocation::Audit(request) => conclude(Outcome::Exit(
            hirsel_cli_package::package_audit::run(compiler, request)?,
        )),
        Invocation::Vendor(request) => {
            conclude(Outcome::Exit(hirsel_cli_package::vendor::run(request)?))
        }
        Invocation::Cache(request) => {
            conclude(Outcome::Exit(crate::cache_cli::run(compiler, request)?))
        }
        Invocation::PrepareClosure(request) => {
            super::packages::prepare_closure(request)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Launcher(request) => match crate::launcher::run(compiler, request)? {},
        Invocation::Serve(request) => {
            if hirsel_core_driver::working_sets::serving() {
                return Err(
                    "a resident compiler serves check, build, run and test requests only".into(),
                );
            }
            let serve = crate::resident::Serve::read(request)?;
            conclude(Outcome::Exit(crate::resident::run(compiler, serve)?))
        }
        Invocation::Adopt(request) => conclude(Outcome::Exit(operator_cli::adopt::run(request))),
        Invocation::Retire(request) => conclude(Outcome::Exit(operator_cli::retire::run(request))),
        Invocation::Login(request) => {
            hirsel_cli_launcher::operator_cli::context::login(request)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::OperatorKeys(request) => {
            operator_cli::operators::run(request, false)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::OperatorRevoke(request) => {
            operator_cli::operators::run(request, true)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::HostPair(request) => {
            hirsel_cli_launcher::operator_cli::context::pair(request)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Host(request) => {
            match hirsel_cli_launcher::operator_cli::host(compiler, request)? {}
        }
        Invocation::Front(request) => conclude(Outcome::Exit(crate::front_cli::run(request)?)),
        Invocation::Secret(request) => conclude(Outcome::Exit(crate::secret_cli::run(request)?)),
        Invocation::Fleet(request) => conclude(launch::fleet_cli::controller(request)?),
        Invocation::Observe(request) => {
            conclude(Outcome::Exit(operator_cli::observe::run(request)))
        }
        Invocation::Deploy(request) => conclude(Outcome::Exit(operator_cli::deploy(request))),
        Invocation::Decide(request) => {
            conclude(Outcome::Exit(operator_cli::decide(compiler, request)))
        }
        Invocation::Call(request) => conclude(Outcome::Exit(crate::call::run(
            crate::call::Options::read(request)?,
        )?)),
        Invocation::Mcp(request) => conclude(Outcome::Exit(crate::call::mcp::run(request)?)),
        Invocation::Dev(request) => conclude(Outcome::Exit(launch::dev::run(compiler, request)?)),
        Invocation::DevControl(request) => {
            conclude(Outcome::Exit(launch::dev::control::run(request)))
        }
        Invocation::DevToken(request) => {
            crate::cli_tools::place_starter::print_token(request)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Store(request) => launch::store_tool(request),
        Invocation::Sdk(mut request) => {
            use hirsel_cli_args::SdkOption;
            if matches!(
                request.command.name,
                "sdk ts-protocol" | "sdk rust-protocol"
            ) {
                crate::sdk_command::write_protocol(request)?;
                return conclude(Outcome::Exit(0));
            }
            if request.command.name == "sdk ts"
                && request
                    .options
                    .iter()
                    .any(|opt| matches!(opt,SdkOption::Target(t) if compute::is_target(t)))
            {
                compute::sdk(compiler, request)?;
                return conclude(Outcome::Exit(0));
            }
            let emit = request
                .options
                .extract_if(.., |option| matches!(option, SdkOption::Emit(_)))
                .filter_map(|option| match option {
                    SdkOption::Emit(value) => Some(value),
                    _ => None,
                })
                .last();
            let kind = output_kind(request.command.name, emit.as_deref())?;
            if request.command.name == "sdk swift" {
                return conclude(Outcome::Exit(crate::sdk_command::swift::run(request)?));
            }
            for option in &request.options {
                if let SdkOption::Target(target) = option {
                    admit_target(target, kind)?;
                }
            }
            let name = request.command.name;
            let options = crate::sdk_command::Options::read(request)?;
            let status = match name {
                "sdk hirsel" => crate::sdk_command::run_hirsel(options)?,
                "sdk swift-remote" => crate::sdk_command::run_swift_remote(options)?,
                "sdk rust-remote" => crate::sdk_command::run_rust_remote(options)?,
                _ => crate::sdk_command::run(options)?,
            };
            conclude(Outcome::Exit(status))
        }
        Invocation::TapeCapture(request) => {
            conclude(Outcome::Exit(operator_cli::tape_capture::run(request)))
        }
        Invocation::Tape(request) => {
            conclude(Outcome::Exit(operator_cli::finite::tape_export(request)))
        }
        Invocation::Simple(request) if request.command.name == "host test-runner" => {
            super::remote_test::serve(compiler)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Up(request) => match crate::launcher::up::install(&request.options) {
            // The join's pending state is durable: the same command finishes it.
            Err(error) if error.is::<crate::launcher::OutcomeUnknown>() => {
                let _ = std::io::Write::write_fmt(
                    &mut hirsel_guard::output::stderr().lock(),
                    format_args!("hirsel: {error}\n"),
                );
                conclude(Outcome::Exit(75))
            }
            installed => {
                installed?;
                conclude(Outcome::Exit(0))
            }
        },
        Invocation::HostReady(request) => {
            crate::launcher::up::ready(&request.options)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Simple(request) if request.command.name == "launcher run" => {
            let image = request.positional.ok_or("launcher run requires IMAGE")?;
            let arguments =
                crate::launch_settings::registry_readiness_arguments(request.arguments)?;
            conclude(Outcome::Exit(hirsel_launch::run(
                Path::new(&image),
                arguments.into_iter().map(Into::into),
            )?))
        }
        Invocation::Simple(request) if request.command.name == "manifest show" => {
            crate::release_manifest::show(Path::new(
                request
                    .positional
                    .as_deref()
                    .ok_or("manifest show requires a path")?,
            ))?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Simple(request) => conclude(Outcome::Exit(hirsel_cli_output::schema_help(
            Some(request.command),
            json,
        ))),
        Invocation::New(request) => {
            let target = request
                .positional
                .as_deref()
                .ok_or("new requires a directory or scoped package name")?;
            let template = match request.options.as_slice() {
                [] => crate::cli_tools::Scaffold::Application,
                [NewOption::Lib] => crate::cli_tools::Scaffold::Library,
                [NewOption::Place] => crate::cli_tools::Scaffold::Place,
                _ => return Err("--lib and --place are mutually exclusive".into()),
            };
            crate::cli_tools::new_package(target, template)?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Fmt(request) => {
            use hirsel_core_syntax::{FormatAction, ParseMode};
            let action = if request.options.contains(&FmtOption::FmtCheck) {
                FormatAction::Check
            } else {
                FormatAction::Write
            };
            let explicit_data = request.options.contains(&FmtOption::FmtData);
            let signatures = request.options.contains(&FmtOption::Signatures);
            if explicit_data && signatures {
                return Err("data and signature modes are mutually exclusive".into());
            }
            let source_mode = if explicit_data {
                ParseMode::Data
            } else if signatures {
                ParseMode::Signatures
            } else {
                ParseMode::Source
            };
            let stdin = request.options.contains(&FmtOption::FmtStdin);
            let mut paths = vec![];
            for path in request.positional.iter().chain(&request.arguments) {
                let path = PathBuf::from(path);
                let mode = if path.extension().is_some_and(|ext| ext == "hcfg") {
                    if signatures {
                        return Err("data and signature modes are mutually exclusive".into());
                    }
                    ParseMode::Data
                } else {
                    source_mode
                };
                if mode == ParseMode::Data && path.is_dir() {
                    return Err("data formatting requires files or --stdin".into());
                }
                paths.push((path, mode));
            }
            let status = match (stdin, paths.is_empty()) {
                (true, true) => crate::cli_tools::format_stdin(action, source_mode)?,
                // `check`, `test`, `audit` and `build` all default to the current
                // package; fmt is the same content command, so it does too.
                (false, true) => {
                    crate::cli_tools::format(&[(PathBuf::from("."), source_mode)], action)?
                }
                (false, false) => crate::cli_tools::format(&paths, action)?,
                (true, false) => return Err("fmt --stdin takes no paths".into()),
            };
            conclude(Outcome::Exit(status))
        }
        Invocation::Explain(request) => {
            let shape = request.options.iter().find_map(|option| match option {
                ExplainOption::ExplainShape(shape) => Some(shape.as_str()),
                _ => None,
            });
            crate::cli_tools::explain(
                request.positional.as_deref(),
                shape,
                request.options.contains(&ExplainOption::ListRules),
                request.options.contains(&ExplainOption::Json),
            )?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Docs(request) => conclude(Outcome::Exit(crate::docs::cli::run(request))),
        Invocation::ConfigExport(request) => {
            let path = request.positional.ok_or("config export requires FILE")?;
            if request.options.is_empty() {
                return Err("config export requires --json".into());
            }
            let mut bytes = Vec::new();
            hirsel_config_schema::export(
                Path::new(&path),
                &hirsel_config_schema::catalog(),
                &mut bytes,
            )?;
            let value: serde_json::Value = serde_json::from_slice(&bytes)?;
            let mut env = hirsel_cli_output::Envelope::read("config export");
            env.set_result(value);
            conclude(Outcome::Exit(env.render(true)))
        }
        Invocation::DataCheck(request) => {
            use hirsel_cli_args::DataCheckOption;
            let path = request.positional.ok_or("data check requires FILE")?;
            let (mut schema, mut package, mut json) = (None, None, false);
            for option in request.options {
                match option {
                    DataCheckOption::DataSchema(value) => schema = Some(value),
                    DataCheckOption::DataPackage(value) => package = Some(value),
                    DataCheckOption::Json => json = true,
                }
            }
            let checked = crate::data_check::run(
                compiler,
                Path::new(&path),
                schema.as_deref(),
                package.as_deref(),
            )?;
            let exit = if json {
                envelope::emit_data_check(&checked)
            } else {
                print!("{}", checked.text());
                checked.verdict.exit()
            };
            conclude(Outcome::Exit(exit))
        }
        Invocation::ConfigVectorPackage(request) => {
            let (Some(package), [vector, directory]) =
                (request.positional.as_deref(), request.arguments.as_slice())
            else {
                return Err(
                    "config vector-package requires PACKAGE.hcfg VECTOR.hcfg ABSOLUTE_FIXTURE_DIR"
                        .into(),
                );
            };
            let composed = hirsel_config_schema::vector_package(
                Path::new(package),
                Path::new(vector),
                Path::new(directory),
            )?;
            std::io::Write::write_all(
                &mut hirsel_guard::output::stdout().lock(),
                composed.as_bytes(),
            )?;
            conclude(Outcome::Exit(0))
        }
        Invocation::Lsp(_) => conclude(Outcome::Exit(crate::lsp::run(compiler)?)),
        Invocation::Eval(request) => conclude(Outcome::Exit(crate::eval::run(compiler, request)?)),
        Invocation::Compiler(request) if remote_test::requested(&request) => {
            conclude(Outcome::Exit(remote_test::client(compiler, request)?))
        }
        Invocation::Compiler(request) => workspace::route(compiler, request, sdk_describe),
    }
}

/// Run the request `args` names (the arguments after the program name) and
/// exit with its status, through a resident compiler when one serves the
/// request's store (`crate::resident`). Process setup (allocator guard,
/// signal dispositions, inherited descriptors) is the caller's.
pub fn main(compiler: hirsel_core_ids::CompilerIdentity, mut args: Vec<String>) -> ! {
    if let [worker, spool] = args.as_slice()
        && worker == remote_test::WORKER
    {
        let status = match remote_test::worker(compiler, Path::new(spool)) {
            Ok(()) => 0,
            Err(error) => report_request_error(error.as_ref()),
        };
        std::process::exit(status);
    }
    if args.first().is_some_and(|arg| arg == "builtin-rules") {
        std::process::exit(super::builtin_rules::run(compiler, &args[1..]));
    }
    if args
        .first()
        .is_some_and(|arg| arg == module::STORE_RETAIN_WORKER)
    {
        args[0] = "build".into();
        let error = run(compiler, args)
            .err()
            .expect("a one-shot worker exits in conclude");
        std::process::exit(report_request_error(error.as_ref()));
    }
    if args
        .first()
        .is_some_and(|arg| arg == hirsel_core_ids::module_build::WORKER)
    {
        args[0] = "build".into();
        let error = run(compiler, args)
            .err()
            .expect("a one-shot worker exits in conclude");
        use hirsel_core_ids::module_build::ModuleBuild;
        let rejected = error
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
            .and_then(|cause| cause.downcast_ref::<hirsel_core_driver::checked::RejectedCheck>())
            .is_some_and(|r| {
                r.product.resources.is_empty()
                    && r.product.incomplete.is_empty()
                    && !r.product.diagnostics.is_empty()
            });
        let reply = if rejected {
            ModuleBuild::Rejected
        } else {
            ModuleBuild::ToolRefusal
        };
        println!("{}", serde_json::to_string(&reply).unwrap());
        std::process::exit(report_request_error(error.as_ref()));
    }
    if let Some(worker) = compiler_worker(compiler, &args) {
        std::process::exit(worker);
    }
    let report = if args.first().is_some_and(|arg| arg == "test") {
        match hirsel_meter::law_report::Report::from_env() {
            Ok(report) => report,
            Err(error) => std::process::exit(report_request_error(&error)),
        }
    } else {
        None
    };
    let bypass_resident = structured_execution(&args).is_some();
    if report.is_none()
        && !bypass_resident
        && let Some(code) = crate::resident::submit(&args)
    {
        std::process::exit(code);
    }
    let _timing = hirsel_meter::law_report::enter(report);
    let error = launch::retry_damaged_body::<()>(|| match run(compiler, args.clone()) {
        Ok(outcome) => match conclude(outcome) {
            Ok(_) => unreachable!("a one-shot request exits in conclude"),
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    })
    .unwrap_err();
    if let Some((command, is_stream)) = hirsel_cli_args::render::detect_json_invocation(&args) {
        launch::check_memory_limit(error.as_ref());
        let mut env = error_to_envelope(command.clone(), &args, error);
        let code = if is_stream {
            hirsel_cli_args::render::emit_stream_end(
                serde_json::json!({"command": command}),
                &mut env.inner,
            )
        } else {
            env.render(true)
        };
        std::process::exit(code);
    }
    std::process::exit(launch::admit(report_request_error(error.as_ref())))
}

fn check_registry_member(
    compiler: hirsel_core_ids::CompilerIdentity,
    resolution: &hirsel_pkg::package_resolve::Resolution,
    id: &hirsel_pkg::package_content::Id,
    libraries: Option<&str>,
    scratch: Option<&Path>,
) -> hirsel_cli_package::registry_publish::contract::Result<()> {
    use hirsel_cli_package::registry_publish::contract::Refusal;
    use hirsel_envelope::RefusalCode;
    let manifest = &resolution.workspace.members[id].manifest_path;
    let refused = || {
        Refusal::refused(
            RefusalCode::RegistryCheckFailed,
            format!("publish: {} does not check", manifest.display()),
        )
    };
    let check = hirsel_cli_args::COMMANDS
        .iter()
        .find(|spec| spec.name == "check")
        .unwrap();
    let mut options = Vec::new();
    if let Some(path) = libraries {
        options.push(Opt::Libraries(path.to_owned()));
    }
    if let Some(path) = scratch {
        options.push(Opt::Store(
            path.join("compiler").to_string_lossy().into_owned(),
        ));
    }
    let invocation = Request {
        command: check,
        positional: Some(manifest.parent().unwrap().to_string_lossy().into_owned()),
        options,
        arguments: Vec::new(),
        typed: Vec::new(),
    };
    let app = resolution
        .package_dir(
            id,
            true,
            hirsel_core_driver::installation::installed_packages,
        )
        .map_err(|error| Refusal::refused(RefusalCode::RegistryCheckFailed, error))?;
    let (checked, printed) = hirsel_guard::output::capture(|| {
        match run_compiler_request(
            compiler,
            invocation,
            check.name,
            OutputKind::Executable,
            false,
            None,
            None,
            PackageInput::Captured(app),
            None,
            Default::default(),
            None,
            None,
            None,
        ) {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let diags = error
                    .downcast_ref::<std::io::Error>()
                    .and_then(|io_err| {
                        io_err.get_ref().and_then(|c| {
                            c.downcast_ref::<hirsel_core_driver::checked::RejectedCheck>()
                        })
                    })
                    .and_then(|rejected| rejected.product.all_machine_diagnostics().ok())
                    .unwrap_or_default();
                report_request_error(error.as_ref());
                Err(refused().with_diagnostics(diags))
            }
        }
    });
    for bytes in [&printed.err, &printed.out] {
        eprint!("{}", String::from_utf8_lossy(bytes));
    }
    match checked {
        Ok(Ok(Outcome::Exit(0))) => Ok(()),
        Ok(Err(refusal)) => Err(refusal),
        Ok(Ok(_)) => Err(refused()),
        Err(_) => Err(Refusal::internal(
            "the publish check terminated unexpectedly",
        )),
    }
}

pub(in crate::request) fn run_compiler(
    compiler: hirsel_core_ids::CompilerIdentity,
    mut invocation: Request<Opt>,
    dev: Option<compiler::BuildRequest<'_, '_>>,
    sdk_describe: bool,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if invocation.command.name == "build"
        && invocation
            .options
            .iter()
            .any(|opt| matches!(opt,Opt::Target(t) if compute::is_target(t)))
    {
        compute::build(compiler, invocation.positional, invocation.options, false)?;
        return conclude(Outcome::Exit(0));
    }
    if invocation.command.name == "tape replay"
        && !invocation.options.iter().any(|o| matches!(o, Opt::Tape(_)))
    {
        return conclude(Outcome::Exit(
            hirsel_cli_launcher::operator_cli::desk::replay(invocation),
        ));
    }
    let structured = matches!(invocation.command.name, "run" | "prof run")
        && invocation.options.contains(&Opt::Json);
    let streams = if structured {
        match launch::guest_streams() {
            Ok(streams) => Some(streams),
            Err(error) => {
                use hirsel_cli_output::{ContractMode, Envelope, Failure};
                let mut env = Envelope::read(invocation.command.name);
                env.contract = ContractMode::Execute;
                env.fail(Failure::input("guest_streams", error));
                return conclude(Outcome::Exit(env.render(true)));
            }
        }
    } else {
        None
    };
    let emit = invocation
        .options
        .extract_if(.., |option| matches!(option, Opt::Emit(_)))
        .filter_map(|option| match option {
            Opt::Emit(value) => Some(value),
            _ => None,
        })
        .last();
    let emit_recipe = emit.as_deref() == Some("recipe");
    if emit_recipe
        && (invocation.command.name != "build"
            || !invocation
                .options
                .iter()
                .any(|o| matches!(o, Opt::CodeStore(_)))
            || invocation.options.iter().any(|o| {
                matches!(
                    o,
                    Opt::Recipe(_)
                        | Opt::Output(_)
                        | Opt::ReleaseManifest(_)
                        | Opt::LogicalChargeReport(_)
                )
            }))
    {
        return conclude(Outcome::Exit(hirsel_cli_output::invalid(
            invocation.command.name,
            "--emit recipe requires build --code-store DIR and refuses executable output options"
                .into(),
            invocation.options.contains(&Opt::Json),
        )));
    }
    let output_kind = output_kind(
        invocation.command.name,
        emit.as_deref().filter(|_| !emit_recipe),
    )?;
    let profile = matches!(invocation.command.name, "prof run" | "prof replay")
        .then(|| crate::prof_command::Run::read(&mut invocation))
        .transpose()?;
    // `hirsel fix` is a check request repeated around the applier's rounds.
    let admit = (invocation.command.name == "fix").then(|| {
        let mut admit = hirsel_core_driver::diagnostics::apply::Admit::default();
        for option in invocation.options.extract_if(.., |option| {
            matches!(option, Opt::FixMaybe | Opt::FixPlaceholder)
        }) {
            match option {
                Opt::FixMaybe => admit.maybe = true,
                _ => admit.placeholder = true,
            }
        }
        admit
    });
    let command = if invocation.command.name == "fleet sim" {
        if let Some(simulator) = launch::fleet_cli::prepare(&mut invocation)? {
            return conclude(Outcome::Launch(simulator));
        }
        "run"
    } else if admit.is_some() {
        "check"
    } else {
        invocation.command.name
    };
    if command == "tape replay"
        && invocation
            .options
            .iter()
            .any(|option| matches!(option, Opt::HostState(_)))
    {
        return conclude(Outcome::Exit(hirsel_cli_launcher::operator_cli::replay(
            invocation,
        )?));
    }
    let (package_mode, package_store, package_out) = packages::options(&mut invocation, command);
    let transport = package_mode.transport();
    let mut remote_settings = crate::launch_settings::Assignments::default();
    for setting in invocation.options.extract_if(
        ..,
        |opt| matches!(opt, Opt::Setting(value) if value.starts_with("host.remote.")),
    ) {
        if let Opt::Setting(value) = setting {
            remote_settings.insert(&value)?;
        }
    }
    let checks_source = matches!(command, "check" | "build" | "run");
    let config = hirsel_config_schema::user_config::load()?;
    if checks_source
        && let Some(data) = config
            .as_ref()
            .and_then(|c| c.host.as_ref())
            .and_then(|h| h.data.as_ref())
    {
        use crate::launch_settings::{SCHEMA_DEPTH, SCHEMA_NODES};
        for (field, value) in [
            (SCHEMA_NODES, data.schema_nodes),
            (SCHEMA_DEPTH, data.schema_depth),
        ] {
            if let Some(n) = value {
                invocation
                    .options
                    .push(Opt::Setting(format!("{}={n}", field.key)));
            }
        }
    }
    if command == "run" {
        flags::foreign_arguments(
            &mut invocation,
            config.as_ref().and_then(|c| c.foreign.as_ref()),
        )?;
    }
    let (remote, verdict_epochs) = flags::remote_session(
        &transport,
        super::remote_test::leaf_reader(config.and_then(|c| c.cache))?,
        &invocation.options,
        remote_settings,
        compiler,
    )?;
    let json = invocation.options.contains(&Opt::Json);
    let name = invocation.command.name;
    let store = |package_store, transport| {
        hirsel_pkg::package_store::PackageStore::with_transport(package_store, transport)
    };
    let result = if matches!(command, "lock" | "fetch" | "pack") {
        let store = store(package_store, transport)?;
        packages::run(
            compiler,
            invocation,
            store,
            package_mode,
            package_out,
            remote,
        )
    } else if let Some(admit) = admit {
        let mut run = super::output::fix::Run::new(admit);
        loop {
            let round = hirsel_cli_args::Request {
                command: invocation.command,
                options: invocation.options.clone(),
                positional: invocation.positional.clone(),
                arguments: Vec::new(),
                typed: Vec::new(),
            };
            let store = store(package_store.clone(), transport.clone());
            let outcome = run_compiler_request(
                compiler,
                round,
                command,
                output_kind,
                false,
                None,
                None,
                PackageInput::Discover(package_mode, store),
                remote.clone(),
                Arc::clone(&verdict_epochs),
                None,
                None,
                Some(&mut run),
            );
            match outcome {
                Err(error) => {
                    run.abort_pending()?;
                    if json
                        && error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                            error.get_ref().is_some_and(|cause| {
                                cause.is::<hirsel_core_driver::checked::RejectedCheck>()
                            })
                        })
                    {
                        let mut env = error_to_envelope(name.into(), &[], error);
                        env.set_result(
                            serde_json::json!({"check": {"accepted": false}, "fix": run.report}),
                        );
                        break Ok(Outcome::Exit(env.render(true)));
                    }
                    break Err(error);
                }
                Ok(outcome) if !std::mem::take(&mut run.again) => break Ok(outcome),
                Ok(_) => {}
            }
        }
    } else if let Some(reference) = (name == "check")
        .then(|| super::check_against::reference(&mut invocation))
        .flatten()
    {
        super::check_against::run(
            compiler,
            invocation,
            reference,
            package_mode,
            || store(package_store.clone(), transport.clone()),
            remote,
        )
    } else {
        let store = store(package_store, transport);
        run_compiler_request(
            compiler,
            invocation,
            if sdk_describe {
                "sdk describe"
            } else {
                command
            },
            output_kind,
            emit_recipe,
            profile,
            streams,
            PackageInput::Discover(package_mode, store),
            remote,
            verdict_epochs,
            None,
            dev,
            None,
        )
    };
    if json
        && let Err(error) = &result
        && let Some(refusal) =
            error.downcast_ref::<hirsel_pkg::package_workspace::WorkspaceRootRefusal>()
    {
        use hirsel_cli_output::{Envelope, Failure};
        let mut env = Envelope::read(name);
        env.set_result(serde_json::to_value(refusal)?);
        env.fail(Failure::input("package", refusal.to_string()));
        return conclude(Outcome::Exit(env.render(true)));
    }
    // A check, fix or build request that could not be made still answers
    // `--json` with its document. Let a recoverable damaged-body error bubble
    // out on the first pass so the caller can heal and retry cleanly.
    if json
        && matches!(name, "check" | "fix" | "build")
        && let Err(error) = &result
        && (launch::repairing_damaged_body()
            || !hirsel_core_driver::is_recoverable_damaged_body(error.as_ref()))
    {
        launch::check_memory_limit(error.as_ref());
        use hirsel_cli_output::{ContractMode, Envelope, Failure};
        let mut env = Envelope::read(name);
        if name != "check" {
            env.contract = ContractMode::Execute;
        }
        env.fail(Failure::input(
            "request",
            crate::toolchain::diagnostic(error.as_ref()),
        ));
        return conclude(Outcome::Exit(env.render(true)));
    }
    result
}
