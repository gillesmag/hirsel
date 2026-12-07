//! The C main owns argv views, calls the named OS boundary, then frees views.
use super::*;
use cranelift_codegen::ir::{InstBuilder, Value, condcodes::IntCC};
use hirsel_core_layout::abi_layout as abi;

pub(super) fn emit(
    object: &mut ObjectModule,
    unwind: &mut Unwind,
    target: Target,
    plan: &Plan<'_>,
    data: &data::Tables,
    entry: FuncId,
    foreign_waits: bool,
    uses: RuntimeUses,
    build: Option<DataId>,
    descriptors: Option<(DataId, DataId)>,
    launch: DataId,
) -> Result<()> {
    let mut context = object.make_context();
    context.func.signature = signature(object, &[I32, I64], Some(I32));
    let main = object
        .declare_function("main", Linkage::Export, &context.func.signature)
        .map_err(error)?;
    let mut frontend = FunctionBuilderContext::new();
    let mut f = Code {
        object,
        b: FunctionBuilder::new(&mut context.func, &mut frontend),
    };
    let start = f.b.create_block();
    f.b.append_block_params_for_function_params(start);
    f.b.switch_to_block(start);
    let parameters = f.b.block_params(start).to_vec();
    if plan.front_reload_stdin {
        let status = f.value_call("hirsel_core_front_reload_stdin", I8, &parameters)?;
        let (failed, ready) = f.if_nonzero(status);
        f.b.switch_to_block(failed);
        let status = f.b.ins().uextend(I32, status);
        f.b.ins().return_(&[status]);
        f.b.switch_to_block(ready);
    }
    match target.arch() {
        hirsel_core_layout::Arch::X86_64 => f.void_call("hirsel_core_init_isa", &[])?,
        hirsel_core_layout::Arch::Aarch64 => {}
    }
    if plan.law_timing {
        f.void_call("hirsel_core_law_timing_init", &[])?;
    }
    if let Some((keys, symbols)) = &plan.reach {
        for (index, symbol) in symbols.iter().enumerate() {
            let word = (index as u64).to_le_bytes().to_vec();
            data::bytes(f.object, Some(symbol), word, 8)?;
        }
        let text: Vec<u8> = keys
            .iter()
            .flat_map(|key| key.bytes().chain([b'\n']))
            .collect();
        let len = f.constant(text.len() as u64);
        let count = f.constant(keys.len() as u64);
        let text = data::bytes(f.object, None, text, 1)?;
        let text = f.address(text);
        f.void_call("hirsel_core_law_reach_sites", &[text, len, count])?;
    }
    if let Some(bytes) = plan.stack_reserve() {
        let bytes = f.constant(bytes);
        f.void_call("hirsel_core_stack_reserve", &[bytes])?;
    }
    if plan.coverage {
        coverage_open(&mut f, target.object_format(), main)?;
    }
    if let Some(symbol) = &plan.store_teardown_fn {
        let sig = signature(f.object, &[I64, I64, I64], Some(I8));
        let func = f
            .object
            .declare_function(symbol, Linkage::Import, &sig)
            .map_err(error)?;
        let func = f.object.declare_func_in_func(func, f.b.func);
        let addr = f.b.ins().func_addr(I64, func);
        f.void_call("hirsel_core_test_db_teardown_register", &[addr])?;
    }
    let argc = f.b.ins().uextend(I64, parameters[0]);
    let n = f.b.ins().iadd_imm_s(argc, -1);
    let one = f.constant(1);
    let size = f.constant(16);
    let count = f.b.ins().select(n, n, one);
    let args = f.value_call("calloc", I64, &[count, size])?;
    let (allocated, stopped) = f.if_nonzero(args);
    f.b.switch_to_block(stopped);
    let message = f.string(b"run stop: HostMemory\n")?;
    let stderr = f
        .object
        .declare_data(
            // libSystem names its stderr stream `__stderrp`.
            match target.os() {
                hirsel_core_layout::Os::Linux => "stderr",
                hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => "__stderrp",
            },
            Linkage::Import,
            true,
            false,
        )
        .map_err(error)?;
    let stderr_address = f.address(stderr);
    let stderr = f.load(I64, stderr_address, 0);
    f.value_call("fputs", I32, &[message, stderr])?;
    f.return_i32(102);
    f.b.switch_to_block(allocated);
    argv(&mut f, parameters[1], args, n)?;
    let config = f.stack(abi::OS_CONFIG_BYTES, 3);
    let directories = f.address(data.directories);
    let requirements = f.address(data.parameters);
    let limit = f.constant(plan.root_limit);
    let grant_mask = hirsel_core_net::derived_grant_mask(plan.parameters);
    let mask = f.constant(grant_mask);
    let directories_count = hirsel_core_net::bound_directories(plan.parameters).count();
    let directories_len = f.constant(directories_count as u64);
    let secret_grants_count = hirsel_core_net::bound_secret_grants(plan.parameters).count();
    let cred_grants_count = hirsel_core_net::bound_cred_grants(plan.parameters).count();
    let has_cred_grant = hirsel_core_net::bound_cred_grants(plan.parameters).any(|g| g.is_some());
    let parameters_len = f.constant(plan.parameters.len() as u64);
    let streams = f.constant((2u64 << 32) | 1);
    let net_rules = f.address(data.net_rules);
    let net_rules_len = f.constant((plan.net_rules.len() + plan.unix_roots.len()) as u64);
    let triple = target.triple();
    let target_data = data::bytes(f.object, None, triple.as_bytes().to_vec(), 1)?;
    let target_address = f.address(target_data);
    let target_len = f.constant(triple.len() as u64);
    let mut has_startup_table = false;
    let mut table = |needed: bool, symbol: &str| -> Result<Value> {
        if !needed {
            return Ok(f.constant(0));
        }
        has_startup_table = true;
        let operations = f
            .object
            .declare_data(symbol, Linkage::Import, false, false)
            .map_err(error)?;
        Ok(f.address(operations))
    };
    use hirsel_core_ids::launch::GrantKind;
    // A managed Place or recording can receive the launcher's scratch directory.
    let directory_ops = table(
        directories_count > 0 || plan.place || plan.recording,
        "hirsel_core_os_directory_ops",
    )?;
    let process_ops = table(
        plan.replay.is_none() && grant_mask & GrantKind::Process.bit() != 0,
        "hirsel_core_os_process_ops",
    )?;
    // A seat's Net and resolver arrive on private launcher descriptors.
    let socket_activation = table(
        plan.replay.is_none() && (grant_mask & GrantKind::Net.bit() != 0 || uses.reads_seat),
        "hirsel_core_os_socket_activation",
    )?;
    let secret_ops = table(
        plan.replay.is_none() && secret_grants_count > 0,
        "hirsel_core_os_secret_ops",
    )?;
    let cred_ops = table(has_cred_grant, "hirsel_core_os_cred_ops")?;
    let env_ops = table(
        plan.replay.is_none() && grant_mask & GrantKind::Env.bit() != 0,
        "hirsel_core_os_env_ops",
    )?;
    let exec_ops = table(!plan.exec.is_empty(), "hirsel_core_os_exec_ops")?;
    let compiler_ops = table(plan.designates_compiler(), "hirsel_core_os_compiler_ops")?;
    let stdin_secret_ops = table(
        plan.replay.is_none() && uses.reads_secret && grant_mask & GrantKind::Stdin.bit() != 0,
        "hirsel_core_os_stdin_secret_ops",
    )?;
    let places_ops = table(
        plan.parameters
            .iter()
            .any(|r| matches!(r.kind(), GrantKind::Places | GrantKind::Seed)),
        "hirsel_core_os_places_ops",
    )?;
    let place_ops = table(plan.place, "hirsel_core_os_place_ops")?;
    let revision = f
        .object
        .declare_data("hirsel_code_revision", Linkage::Import, false, false)
        .map_err(error)?;
    let revision = f.address(revision);
    let launch_word = f.address(launch);
    let place = f.load(I64, launch_word, 0);
    let loaders = match data.loaders {
        Some(table) => f.address(table),
        None => f.constant(0),
    };
    let foreign_pins = match data.foreign_pins {
        Some(table) => f.address(table),
        None => f.constant(0),
    };
    let foreign_pins_len = f.constant(plan.foreign_pins.len() as u64);
    for (offset, value) in [
        (abi::OS_CONFIG_LOADERS, loaders),
        (abi::OS_CONFIG_FOREIGN_PINS, foreign_pins),
        (abi::OS_CONFIG_FOREIGN_PINS_LEN, foreign_pins_len),
        (abi::OS_CONFIG_ROOT_LIMIT, limit),
        (abi::OS_CONFIG_ARGS, args),
        (abi::OS_CONFIG_ARGS_LEN, n),
        (abi::OS_CONFIG_DIRECTORIES, directories),
        (abi::OS_CONFIG_DIRECTORIES_LEN, directories_len),
        (abi::OS_CONFIG_GRANT_MASK, mask),
        (abi::OS_CONFIG_STREAMS, streams),
        (abi::OS_CONFIG_PARAMETERS, requirements),
        (abi::OS_CONFIG_PARAMETERS_LEN, parameters_len),
        (abi::OS_CONFIG_NET_RULES, net_rules),
        (abi::OS_CONFIG_NET_RULES_LEN, net_rules_len),
        (abi::OS_CONFIG_TARGET, target_address),
        (abi::OS_CONFIG_TARGET_LEN, target_len),
        (abi::OS_CONFIG_DIRECTORY_OPS, directory_ops),
        (abi::OS_CONFIG_PROCESS_OPS, process_ops),
        (abi::OS_CONFIG_SOCKET_ACTIVATION, socket_activation),
        (abi::OS_CONFIG_SECRET_GRANTS, f.address(data.secret_grants)),
        (
            abi::OS_CONFIG_SECRET_GRANTS_LEN,
            f.constant(secret_grants_count as u64),
        ),
        (abi::OS_CONFIG_SECRET_OPS, secret_ops),
        (abi::OS_CONFIG_CRED_OPS, cred_ops),
        (abi::OS_CONFIG_PLACES_OPS, places_ops),
        (abi::OS_CONFIG_PLACE_OPS, place_ops),
        (abi::OS_CONFIG_CRED_GRANTS, f.address(data.cred_grants)),
        (
            abi::OS_CONFIG_CRED_GRANTS_LEN,
            f.constant(cred_grants_count as u64),
        ),
        (abi::OS_CONFIG_ENV_PATTERNS, f.address(data.env_patterns)),
        (
            abi::OS_CONFIG_ENV_PATTERNS_LEN,
            f.constant(plan.env_patterns.as_ref().map_or(0, String::len) as u64),
        ),
        (abi::OS_CONFIG_ENV_OPS, env_ops),
        (abi::OS_CONFIG_EXEC_BINDINGS, f.address(data.exec_bindings)),
        (
            abi::OS_CONFIG_EXEC_BINDINGS_LEN,
            f.constant(plan.exec.len() as u64),
        ),
        (abi::OS_CONFIG_EXEC_OPS, exec_ops),
        (abi::OS_CONFIG_REVISION, revision),
        (abi::OS_CONFIG_PLACE, place),
        (abi::OS_CONFIG_COMPILER_OPS, compiler_ops),
        (abi::OS_CONFIG_STDIN_SECRET_OPS, stdin_secret_ops),
        (
            abi::OS_CONFIG_WORKERS,
            f.constant(u64::from(plan.workers.unwrap_or(0))),
        ),
    ] {
        f.store(value, config, offset);
    }
    let names = f.address(data.names);
    let sources = f.address(data.sources);
    let entry = f.object.declare_func_in_func(entry, f.b.func);
    let entry = f.b.ins().func_addr(I64, entry);
    let build = build.map(|build| f.address(build));
    let status = if let (Some(replay), Some(build)) = (plan.replay, build) {
        let path = f.string(replay.path.as_bytes())?;
        let identity = f.string(plan.identity.as_bytes())?;
        let mode = f.constant(if replay.diagnose { 2 } else { 1 });
        let (descriptors, spawns) = match descriptors {
            Some((descriptors, spawns)) => (f.address(descriptors), f.address(spawns)),
            None => (f.constant(0), f.constant(0)),
        };
        // A capture build replays under the capture runtime, which takes
        // the replay entry's arguments and is in the capture archive alone.
        let replay = if plan.capture {
            hirsel_core_ir::capture::ANCHORS
        } else {
            "hirsel_core_os_replay"
        };
        f.value_call(
            replay,
            I8,
            &[
                config,
                names,
                sources,
                entry,
                path,
                mode,
                identity,
                revision,
                build,
                descriptors,
                spawns,
            ],
        )?
    } else if let Some(build) = build {
        let identity = f.string(plan.identity.as_bytes())?;
        match descriptors {
            Some((descriptors, spawns)) => {
                let descriptors = f.address(descriptors);
                let spawns = f.address(spawns);
                f.value_call(
                    "hirsel_core_os_run_recording_with_units",
                    I8,
                    &[
                        config,
                        names,
                        sources,
                        entry,
                        identity,
                        revision,
                        build,
                        descriptors,
                        spawns,
                    ],
                )?
            }
            None => f.value_call(
                "hirsel_core_os_run_recording",
                I8,
                &[config, names, sources, entry, identity, revision, build],
            )?,
        }
    } else if !plan.foreign.is_empty() {
        let waits = f.b.ins().iconst(I8, i64::from(foreign_waits));
        let runner = if uses.spawns_units {
            "hirsel_core_os_run_foreign_with_units"
        } else {
            "hirsel_core_os_run_foreign_with_sources"
        };
        f.value_call(runner, I8, &[config, names, sources, entry, waits])?
    } else if uses.spawns_units {
        let omit_digest = f.b.ins().iconst(I8, i64::from(plan.launch_digest_unused));
        f.value_call(
            "hirsel_core_os_run_with_units",
            I8,
            &[config, names, sources, entry, omit_digest],
        )?
    } else {
        let runner = if plan.launch_digest_unused
            && !has_startup_table
            && data.loaders.is_none()
            && plan.output_streams_only()
        {
            "hirsel_core_os_run_output_streams"
        } else if plan.launch_digest_unused {
            "hirsel_core_os_run_without_digest"
        } else {
            "hirsel_core_os_run_with_sources"
        };
        f.value_call(runner, I8, &[config, names, sources, entry])?
    };
    f.void_call("free", &[args])?;
    if let Some(path) = &plan.charge_report {
        report::emit(&mut f, path)?;
    }
    let status = f.b.ins().uextend(I32, status);
    if plan.coverage {
        // The test's result decides the exit status here, so the outcome is
        // written here: a run that never returns leaves it "not recorded".
        f.void_call("hirsel_core_coverage_outcome", &[status])?;
    }
    f.b.ins().return_(&[status]);
    f.b.seal_all_blocks();
    f.b.finalize(f.object.target_config());
    unwind.define(object, main, &mut context).map_err(error)
}

/// Map the flag section onto the raw file before user code and before any
/// thread starts. The entry's own eight zero bytes are a record-free padding
/// word, so the section and its linker-defined bounds exist in every coverage
/// executable, also one whose bodies have no sites.
fn coverage_open(
    f: &mut Code<'_, '_>,
    format: hirsel_core_layout::ObjectFormat,
    main: FuncId,
) -> Result<()> {
    let mut padding = DataDescription::new();
    padding.define(vec![0; 8].into_boxed_slice());
    hirsel_cranelift::core::place_coverage_record(&mut padding, format);
    let id = f
        .object
        .declare_anonymous_data(true, false)
        .map_err(error)?;
    f.object.define_data(id, &padding).map_err(error)?;
    let mut bound = |name: &str| -> Result<Value> {
        let id = f
            .object
            .declare_data(name, Linkage::Import, true, false)
            .map_err(error)?;
        Ok(f.address(id))
    };
    let [start, stop] = hirsel_core_ir::coverage::bounds(format);
    let start = bound(start)?;
    let stop = bound(stop)?;
    let length = f.b.ins().isub(stop, start);
    let main = f.object.declare_func_in_func(main, f.b.func);
    let entry = f.b.ins().func_addr(I64, main);
    f.void_call("hirsel_core_coverage_open", &[start, length, entry])
}

fn argv(f: &mut Code<'_, '_>, argv: Value, args: Value, n: Value) -> Result<()> {
    let head = f.b.create_block();
    let body = f.b.create_block();
    let done = f.b.create_block();
    f.b.append_block_param(head, I64);
    let zero = f.constant(0);
    f.b.ins().jump(head, &[zero.into()]);
    f.b.switch_to_block(head);
    let i = f.b.block_params(head)[0];
    let more = f.b.ins().icmp(IntCC::UnsignedLessThan, i, n);
    f.b.ins().brif(more, body, &[], done, &[]);
    f.b.switch_to_block(body);
    let offset = f.b.ins().ishl_imm_u(i, 3);
    let address = f.b.ins().iadd(argv, offset);
    let argument = f.load(I64, address, 8);
    let len = f.value_call("strlen", I64, &[argument])?;
    let offset = f.b.ins().ishl_imm_u(i, 4);
    let view = f.b.ins().iadd(args, offset);
    f.store(argument, view, 0);
    f.store(len, view, 8);
    let next = f.b.ins().iadd_imm_u(i, 1);
    f.b.ins().jump(head, &[next.into()]);
    f.b.switch_to_block(done);
    Ok(())
}
