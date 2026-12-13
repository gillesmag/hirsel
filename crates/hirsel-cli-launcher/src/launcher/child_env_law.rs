//! VS-03: a child's environment is built from its kind's allowlist, so a name the
//! launcher's environment holds and no list names (a secret added tomorrow) never reaches it.
use super::*;
use std::collections::BTreeSet;

const LAW: &str = "launcher::laws::child_env_law::children_inherit_only_their_allowlist";
const ROLE: &str = "HIRSEL_LAW_CHILD_ENV_ROLE";

/// Secret-bearing names no denylist ever named (deep audit VS-03).
const SECRETS: [&str; 7] = [
    "HIRSEL_SIGNING_KEY",
    "HIRSEL_OWNER_KEY",
    "HIRSEL_ID_TOKEN",
    "HIRSEL_CHILD_TOKEN",
    "HIRSEL_CHILD_SECRET",
    "HIRSEL_ARCHIVE_SECRET",
    "HIRSEL_DEPOT_TOKEN",
];
/// The names each kind may inherit (launch.md "Child environments"). An application that
/// binds its grants also gets its own XDG bases.
const XDG: [&str; 4] = [
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
];
const HELPER: [&str; 3] = ["HIRSEL_NETWORK_SETTINGS", "HIRSEL_UNTIED", "TMPDIR"];
/// The memory limit the law starts its pack host under.
const PACK_HOST_LIMIT: u64 = 6 << 30;
/// Describe and preview, which bind no live grant, run nothing on the host.
const INSPECTION: [&str; 2] = ["HIRSEL_NETWORK_SETTINGS", "HIRSEL_UNTIED"];
const COMPILER: [&str; 11] = [
    "HOME",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "HIRSEL_CACHE_DIR",
    "HIRSEL_HOME",
    "HIRSEL_OFFLINE",
    "HIRSEL_JOBS",
    "PATH",
    "TMPDIR",
];

/// Prefixes no `Env` grant reads, even `*` (launch.md "Child environments").
const RESERVED: [&str; 4] = ["HIRSEL_", "LISTEN_", "LD_", "DYLD_"];

/// Writes the names of the shell's environment, one per line, sorted, less the `PWD` the
/// shell sets itself.
const NAMES: &str = "env -0 | sed -z 's/=.*//' | tr '\\0' '\\n' | grep -vx PWD | sort";

fn names(bytes: &[u8]) -> BTreeSet<String> {
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Removes the `names` and `bases` an earlier child wrote in `dir`.
fn fresh_reports(dir: &Path) {
    for report in ["names", "bases"] {
        match fs::remove_file(dir.join(report)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => panic!("{report}: {e}"),
            _ => {}
        }
    }
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// What `kind`'s list leaves of this process's environment.
fn inherited(list: &[&str]) -> BTreeSet<String> {
    std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| list.contains(&name.as_str()))
        .collect()
}

/// The names of `seen` this process's environment holds: what a child's start sets for
/// it is its own, not inherited.
fn launchers(mut seen: BTreeSet<String>) -> BTreeSet<String> {
    let ours: BTreeSet<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    seen.retain(|name| ours.contains(name));
    seen
}

/// Fails naming only the unexpected and missing names, never a value.
fn check(kind: &str, seen: BTreeSet<String>, wanted: BTreeSet<String>) {
    let extra: Vec<_> = seen.difference(&wanted).collect();
    let missing: Vec<_> = wanted.difference(&seen).collect();
    assert!(
        extra.is_empty() && missing.is_empty(),
        "{kind}: inherited {extra:?}, lacks {missing:?}"
    );
}

/// Script images, of which image 1's recipe grants `Env=GRANTED_*,HIRSEL_*` and image 2's
/// grants `Env=*`.
struct Granted(Scripts);

impl Images for Granted {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        let mut image = self.0.resolve(assembly)?;
        image.env = match assembly[0] {
            1 => hirsel_core_net::EnvPatterns::parse("GRANTED_*,HIRSEL_*"),
            2 => hirsel_core_net::EnvPatterns::parse("*"),
            _ => None,
        };
        Ok(image)
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        self.resolve(digest)
    }

    fn collect(
        &self,
        keep: &BTreeSet<[u8; 32]>,
        reserved: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
        checkpoint: &mut dyn FnMut(),
    ) -> std::io::Result<u64> {
        self.0.collect(keep, reserved, checkpoint)
    }
}

/// An application's `.xdg`, or a base under it, that is a link refuses the start and makes
/// nothing where it points: an `xdg-*` grant never resolves outside the working directory.
#[test]
fn a_linked_xdg_base_refuses() {
    for linked in [".xdg", ".xdg/state"] {
        let dir = tempfile::tempdir().unwrap();
        let (workdir, outside) = (dir.path().join("app"), dir.path().join("outside"));
        fs::create_dir_all(workdir.join(".xdg")).unwrap();
        fs::create_dir(&outside).unwrap();
        if linked == ".xdg" {
            fs::remove_dir(workdir.join(".xdg")).unwrap();
        }
        std::os::unix::fs::symlink(&outside, workdir.join(linked)).unwrap();
        let dir = fs::File::open(&workdir).unwrap();
        assert!(
            crate::child_env::make_xdg_bases(std::os::fd::AsFd::as_fd(&dir), &workdir).is_err(),
            "{linked}: a link was followed"
        );
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "{linked}");
    }
}

#[test]
fn ingress_worker_cap_is_a_dev_default() {
    use super::super::ingress::{WAKE_WAITERS, command};
    use crate::child_env::{HELPER_DEFAULT_MAX_WORKERS, untied_workers};
    use hirsel_rt_kernel::units::{UNTIED_WORKERS_ENV, capped_default_workers, env_untied_workers};

    let program = Path::new("/bin/true");
    let production = command(program, Some(true), WAKE_WAITERS, false);
    let inherited = std::env::var_os(UNTIED_WORKERS_ENV);
    assert_eq!(
        production
            .get_envs()
            .find(|(name, _)| *name == UNTIED_WORKERS_ENV)
            .and_then(|(_, value)| value),
        inherited.as_deref(),
    );

    let dev = command(program, None, WAKE_WAITERS, true);
    let cap = capped_default_workers(
        HELPER_DEFAULT_MAX_WORKERS,
        hirsel_rt_kernel::host::sys::allowed_cpu_count(),
    );
    assert_eq!(
        untied_workers(&dev),
        Some(env_untied_workers().unwrap_or(cap))
    );
}

#[test]
fn children_inherit_only_their_allowlist() {
    if std::env::var_os(ROLE).is_none() {
        // The launcher is a fresh process whose environment holds the secrets, a random
        // unlisted name, a random name under each reserved prefix, a name its `Env` grant
        // covers, and its own XDG bases (the credentials directory of an installed host).
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let tag = format!("{:X}X{nanos:X}", std::process::id());
        let mut law = std::process::Command::new(std::env::current_exe().unwrap());
        law.args(["--exact", LAW, "--nocapture"])
            .env(ROLE, &tag)
            .env(format!("UNLISTED_{tag}"), "secret")
            .env(format!("GRANTED_{tag}"), "granted")
            .env("HIRSEL_NETWORK_SETTINGS", "/nonexistent")
            .env_remove(hirsel_rt_kernel::units::UNTIED_WORKERS_ENV)
            .env("TMPDIR", std::env::temp_dir())
            .env("AWS_ACCESS_KEY_ID", "secret")
            .env("AWS_REGION", "eu-west-1");
        for secret in SECRETS {
            law.env(secret, "secret");
        }
        for prefix in RESERVED {
            law.env(format!("{prefix}{tag}"), "secret");
        }
        // The activation names a socket-activated launcher holds.
        law.env("LISTEN_FDS", "1")
            .env("LISTEN_PID", "1")
            .env("LISTEN_FDNAMES", "operator");
        for name in XDG {
            law.env(name, "/nonexistent/launcher");
        }
        let host_config = tempfile::tempdir().unwrap();
        law.env("XDG_CONFIG_HOME", host_config.path());
        let status = law.status().unwrap();
        assert!(status.success(), "the launcher process failed: {status}");
        return;
    }
    let tag = std::env::var(ROLE).unwrap();
    let granted = format!("GRANTED_{tag}");
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();

    // An application image without an `Env` grant, one granting `GRANTED_*` and `HIRSEL_*`,
    // and one granting `*`. Install binds the grants; Describe binds none. Each image that
    // binds its grants reports its XDG bases too, which are its own and never the
    // launcher's.
    let report = format!(
        "{NAMES} > \"$PWD/names\"; \
         printf '%s\\n' \"$XDG_CONFIG_HOME\" \"$XDG_CACHE_HOME\" \"$XDG_DATA_HOME\" \
         \"$XDG_STATE_HOME\" > \"$PWD/bases\""
    );
    let state = super::super::private_dir(work.join("state")).unwrap();
    let scripts = images(work, &[&report, &report, &report]);
    let launcher = Launcher::new(&state, Leader, || Ok(Granted(scripts))).unwrap();
    let mut rig = Rig {
        dir: tempfile::tempdir().unwrap(),
        launcher,
    };
    rig.bind();
    let mut install = inherited(&HELPER);
    install.extend(XDG.map(str::to_owned));
    let mut granted_install = install.clone();
    granted_install.insert(granted);
    // `*` covers every name of the launcher's but the reserved ones.
    let mut everything = install.clone();
    everything.extend(
        std::env::vars_os()
            .filter_map(|(name, _)| name.into_string().ok())
            .filter(|name| name != "PWD" && !RESERVED.iter().any(|p| name.starts_with(p))),
    );
    for (n, image, mode, wanted) in [
        (
            1,
            0u8,
            Mode::Install(1, InstallKind::Genesis, Vec::new()),
            install,
        ),
        (
            2,
            1,
            Mode::Install(2, InstallKind::Genesis, Vec::new()),
            granted_install,
        ),
        (
            3,
            2,
            Mode::Install(3, InstallKind::Genesis, Vec::new()),
            everything.clone(),
        ),
        (4, 2, Mode::Describe(attempt(4)), inherited(&INSPECTION)),
        (
            5,
            2,
            Mode::Preview(attempt(5), Vec::new()),
            inherited(&INSPECTION),
        ),
        (
            6,
            2,
            Mode::Prepare(attempt(6), "export-6".into(), Vec::new()),
            everything.clone(),
        ),
        (7, 2, Mode::Serving(7, serve(7, None)), everything.clone()),
    ] {
        let (child, binds) = match mode {
            Mode::Install(g, ..) => (role(Role::Install(g)), true),
            Mode::Serving(g, _) => (serving(g), true),
            Mode::Prepare(a, ..) => (role(Role::Prepare(a)), true),
            Mode::Preview(a, _) => (role(Role::Preview(a)), false),
            _ => (role(Role::Describe(attempt(4))), false),
        };
        // Every child of group `g` that binds its grants runs in its group directory; a
        // describe or preview of a group with no Place runs in the launch's scratch.
        let workdir = if binds {
            state.join("groups/g")
        } else {
            rig.launcher.scratch_of(&group())
        };
        // The binding children share one group directory, so a case reads only what its own
        // child wrote there.
        fresh_reports(&workdir);
        rig.ask(launch(image, mode));
        rig.until(|e| ended(e, &child));
        let seen = launchers(names(&fs::read(workdir.join("names")).unwrap()));
        check(&format!("application {n}"), seen, wanted);
        if binds {
            let bases = String::from_utf8(fs::read(workdir.join("bases")).unwrap()).unwrap();
            // A Place backed by a local Store keeps its XDG bases outside the Store.
            let scratch = rig.launcher.scratch_of(&group());
            let own = ["config", "cache", "data", "state"]
                .map(|dir| format!("{}/.xdg/{dir}", scratch.display()));
            assert_eq!(
                bases.lines().collect::<Vec<_>>(),
                own,
                "application {n}: XDG bases"
            );
        }
    }

    // The Store control helper.
    let control_dir = state.join("groups/g");
    fs::create_dir_all(&control_dir).unwrap();
    fresh_reports(&control_dir);
    rig.launcher.supervisor.store_control = Some(script(
        work,
        "store-control",
        &format!("{NAMES} > \"$PWD/names\""),
    ));
    let control = role(Role::StoreControl(1));
    rig.ask(Request::Start(Launch {
        group: group(),
        assembly: vec![0; 32],
        args: Vec::new(),
        mode: Mode::StoreControl(
            1,
            StoreControl {
                activation: 5,
                store: (11, 12),
                binding: [4; 32],
                allowance: 32 << 20,
                n_place: 1 << 16,
                witness: None,
                claim: Vec::new(),
                horizon: Vec::new(),
                recipe: None,
                opening_recipe: None,
                opening_generation: [0; 32],
            },
        ),
        recording: None,
        generation: [0; 32],
        place: None,
        seat: None,
        memory: None,
        net_allowances: None,
        core_allowances: None,
    }));
    rig.until(|e| ended(e, &control));
    let mut store_control_seen = names(&fs::read(control_dir.join("names")).unwrap());
    assert!(
        store_control_seen.remove(hirsel_rt_kernel::units::UNTIED_WORKERS_ENV),
        "store control should set its default worker cap"
    );
    check("store control", store_control_seen, inherited(&HELPER));

    // The CLI's describe child of an application image.
    let described = crate::describe::preview_child(
        &script(work, "described", NAMES),
        1 << 16,
        Duration::from_secs(10),
        b"",
    )
    .unwrap();
    check("describe", names(&described), inherited(&INSPECTION));

    // A Store helper.
    let directory = fs::File::open(work).unwrap();
    let helper = crate::operator_cli::store_process::command_for(
        &script(work, "helper", NAMES),
        &directory,
        &directory,
    )
    .unwrap()
    .output()
    .unwrap();
    assert!(helper.status.success());
    check("store helper", names(&helper.stdout), inherited(&HELPER));

    // Every helper the launcher starts, each through its own start's command.
    let helpers: [(&str, fn(&Path) -> std::process::Command); 7] = [
        ("pack host", |p| {
            super::super::supervision::packed::command(
                p,
                super::super::pack_host::WorkspaceSettings::DEFAULT,
                PACK_HOST_LIMIT,
            )
        }),
        ("bootstrap", |p| {
            use super::super::bootstrap;
            bootstrap::command(p, Some(0), bootstrap::CatalogMode::Service)
        }),
        ("ingress", |p| {
            super::super::ingress::command(
                p,
                Some(true),
                super::super::ingress::WAKE_WAITERS,
                false,
            )
        }),
        ("journal", |p| super::super::journal::command(p).unwrap()),
        ("link", |p| super::super::link::command(p).unwrap()),
        ("seat erasure", |p| {
            super::super::seat_erasure::command(p, &Default::default()).unwrap()
        }),
        ("telemetry", |p| super::super::telemetry::command(p)),
    ];
    for (n, (kind, command)) in helpers.into_iter().enumerate() {
        let mut started = command(&script(work, &format!("helper-{n}"), NAMES));
        // Only the pack host starts under a memory limit of its own (launch.md "Serving
        // executor"); every other helper keeps the default its guard sets.
        let limit = started
            .get_envs()
            .find(|(name, _)| *name == "HIRSEL_MEMORY_LIMIT")
            .and_then(|(_, value)| value?.to_str()?.parse::<u64>().ok());
        assert_eq!(
            limit,
            (kind == "pack host").then_some(PACK_HOST_LIMIT),
            "{kind}"
        );
        let expected_workers =
            (!matches!(kind, "pack host" | "bootstrap" | "ingress")).then(|| {
                hirsel_rt_kernel::units::capped_default_workers(
                    crate::child_env::HELPER_DEFAULT_MAX_WORKERS,
                    hirsel_rt_kernel::host::sys::allowed_cpu_count(),
                )
            });
        assert_eq!(
            crate::child_env::untied_workers(&started),
            expected_workers,
            "{kind}"
        );
        let ran = started.output().unwrap();
        assert!(ran.status.success(), "{kind}: {}", ran.status);
        let mut seen = launchers(names(&ran.stdout));
        // The pack host's start sets its limit itself (checked above), never the launcher's.
        if limit.is_some() {
            seen.remove("HIRSEL_MEMORY_LIMIT");
        }
        check(kind, seen, inherited(&HELPER));
    }

    // The Fleet controller of a launcher whose `fleet.bucket.*` settings name a bucket: a
    // helper's names, so no `HIRSEL_*` name but the runtime's `HIRSEL_NETWORK_SETTINGS`.
    // Its bucket and credential are bucket rights, and its Route 53 steering key pair is a
    // credential right beside them; no argument holds an access key or a secret key.
    const STEER_KEY_ID: &str = "AKIASTEERTEST";
    const STEER_SECRET: &str = "steering-route53-secret";
    let state = work.join("controller-state");
    fs::create_dir_all(state.join("identity")).unwrap();
    fs::write(
        state.join("identity/steer.key"),
        format!("{STEER_SECRET}\n"),
    )
    .unwrap();
    fs::write(
        state.join("identity/dns.hcfg"),
        format!(
            r#"host_v1.FleetDnsSteering(
                record_name: "edge.example",
                address_zone: "example",
                provider: Route53(
                    hosted_zone: "ZSTEER",
                    access_key_id: "{STEER_KEY_ID}",
                    secret_key: File("steer.key"),
                ),
                edges: [],
            )"#
        ),
    )
    .unwrap();
    const WORKER: &str = "LAWBUCKETACCESS";
    const KEY: &str = "LAWBUCKETSECRETKEY";
    let vault = crate::sealed_store::Vault::at(&state);
    let recovery = hirsel_core_net::host_envelope::public(&[7; 32]).unwrap();
    vault.init(recovery).unwrap();
    for (name, access) in [
        (crate::sealed_store::FLEET_WORKER, WORKER),
        (crate::sealed_store::FLEET_CONTROL, "LAWCONTROLACCESS"),
    ] {
        let bytes = format!(
            r#"{{"AccessKeyId":"{access}","SecretAccessKey":"{KEY}","Token":"","Expiration":"never"}}"#
        );
        let sealed =
            crate::sealed_store::encrypt(name, 1, &vault.recipient().unwrap(), bytes.as_bytes())
                .unwrap();
        vault.install(name, &sealed, false).unwrap();
    }
    fs::write(state.join("store"), br#"{"fleet":{"endpoint":"https://s3.example","region":"auto","bucket":"places","prefix":"f/"},"control_prefix":"f/control/0123456789abcdef0123456789abcdef/","store":null}"#).unwrap();
    let bootstrap = crate::operator_cli::control_bucket::Bootstrap::read(&state)
        .unwrap()
        .unwrap();
    let (mut controller, rights) = super::super::found::command(
        &script(work, "controller", NAMES),
        &state,
        "127.0.0.1:0",
        Some((&bootstrap, true)),
        None,
        &mut Default::default(),
    )
    .unwrap();
    for argument in controller.get_args() {
        let argument = argument.to_str().unwrap();
        assert!(
            !argument.contains(WORKER) && !argument.contains(KEY),
            "fleet controller argument {argument:?} holds a bucket credential"
        );
        for word in [STEER_KEY_ID, STEER_SECRET] {
            let hex = hirsel_core_ids::hex::encode(word.as_bytes());
            assert!(
                !argument.contains(word) && !argument.to_lowercase().contains(&hex),
                "fleet controller argument {argument:?} holds a Route 53 credential"
            );
        }
    }
    let expected_controller_workers = hirsel_rt_kernel::units::capped_default_workers(
        crate::child_env::HELPER_DEFAULT_MAX_WORKERS,
        hirsel_rt_kernel::host::sys::allowed_cpu_count(),
    );
    assert_eq!(
        crate::child_env::untied_workers(&controller),
        Some(expected_controller_workers)
    );
    let ran = controller.output().unwrap();
    assert!(ran.status.success());
    let mut controller_seen = names(&ran.stdout);
    assert!(controller_seen.remove(hirsel_rt_kernel::units::UNTIED_WORKERS_ENV));
    check("fleet controller", controller_seen, inherited(&HELPER));
    use hirsel_core_net::secret_rights::{EDGE_DNS_CRED, FLEET_SEAT, SEAT_CRED_MATERIAL, label};
    let material = &rights
        .iter()
        .find(|right| right.label == label(FLEET_SEAT, SEAT_CRED_MATERIAL))
        .expect("the controller's bucket credential is a bucket right")
        .material;
    let material = std::str::from_utf8(material).unwrap();
    assert!(material.contains(WORKER) && material.contains(KEY));
    let steering = rights
        .iter()
        .find(|right| right.label == label(EDGE_DNS_CRED, 0))
        .expect("the controller's Route 53 key pair is a credential right");
    assert_eq!(steering.policy, "kdf");
    assert_eq!(
        std::str::from_utf8(&steering.material).unwrap(),
        format!(
            r#"{{"AccessKeyId":"{STEER_KEY_ID}","SecretAccessKey":"{STEER_SECRET}","Token":"","Expiration":"never"}}"#
        )
    );

    // The compiler building submitted source.
    let built = (crate::launcher::admit::compiler_at(script(work, "compiler", NAMES)))(&[])
        .unwrap()
        .output()
        .unwrap();
    assert!(built.status.success());
    check("compiler", names(&built.stdout), inherited(&COMPILER));
}

const RESERVED_LAW: &str =
    "launcher::laws::child_env_law::reserved_env_overrides_or_clears_the_invokers_value";

/// APP-4: an absent optional link clears its reserved name even when the invoker's shell
/// holds one, a supplied link replaces the shell's value, the arguments are untouched, and
/// a name outside the `Env` grant or one the launcher owns refuses before any start.
#[test]
fn reserved_env_overrides_or_clears_the_invokers_value() {
    use hirsel_core_net::{EnvPatterns, ReservedEnv, ReservedEnvRefusal};
    if std::env::var_os(ROLE).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", RESERVED_LAW, "--nocapture"])
            .env(ROLE, "reserved")
            .env("APPLINK_ABSENT", "shell")
            .env("APPLINK_BOUND", "shell")
            .env("APPLINK_OTHER", "kept")
            .status()
            .unwrap();
        assert!(status.success(), "the launcher process failed: {status}");
        return;
    }
    let patterns = EnvPatterns::parse("APPLINK_*,TMPDIR,XDG_*").unwrap();
    let reserved = ReservedEnv::new([
        ("APPLINK_ABSENT".to_owned(), None),
        (
            "APPLINK_BOUND".to_owned(),
            Some(b"tcp://127.0.0.1:4100".to_vec()),
        ),
    ])
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let work = fs::File::open(dir.path()).unwrap();
    let kind = crate::child_env::application(
        Some(&patterns),
        &reserved,
        std::os::fd::AsFd::as_fd(&work),
        dir.path(),
        None,
    )
    .unwrap();
    let out = crate::child_env::command("/bin/sh", kind)
        .args([
            "-c",
            r#"printf '%s|%s|%s|%s' "${APPLINK_ABSENT-unset}" "$APPLINK_BOUND" "$APPLINK_OTHER" "$1""#,
            "sh",
            "user arg",
        ])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "unset|tcp://127.0.0.1:4100|kept|user arg"
    );

    let refuses = |name: &str, patterns: Option<&EnvPatterns>| {
        let one = ReservedEnv::new([(name.to_owned(), Some(b"v".to_vec()))]).unwrap();
        let error = crate::child_env::check_reserved(patterns, &one).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied, "{name}");
    };
    refuses("OTHER_NAME", Some(&patterns));
    refuses("APPLINK_BOUND", None);
    refuses("TMPDIR", Some(&patterns));
    refuses("XDG_STATE_HOME", Some(&patterns));
    refuses(
        "HIRSEL_NETWORK_SETTINGS",
        Some(&EnvPatterns::parse("*").unwrap()),
    );
    assert_eq!(
        ReservedEnv::new([
            ("A".to_owned(), None),
            ("A".to_owned(), Some(b"x".to_vec()))
        ]),
        Err(ReservedEnvRefusal::Conflict("A".into()))
    );
    assert_eq!(
        ReservedEnv::new([("A=B".to_owned(), None)]),
        Err(ReservedEnvRefusal::Name("A=B".into()))
    );
    assert_eq!(
        ReservedEnv::new([("A".to_owned(), Some(b"x\0y".to_vec()))]),
        Err(ReservedEnvRefusal::Value("A".into()))
    );
}
