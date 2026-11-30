//! Options read before the first program argument.
use super::{Metadata, OsConfig, OsStr, OsStrExt, OwnedFd, Path, StartupError, bytes, io};

pub(crate) struct HostLaunch {
    pub(crate) control: std::sync::Mutex<Option<OwnedFd>>,
    pub(crate) front: std::sync::Mutex<Option<OwnedFd>>,
    pub(crate) scratch: u64,
}

impl HostLaunch {
    pub(super) fn new((control, front): (OwnedFd, OwnedFd), scratch: u64) -> Self {
        Self {
            control: Some(control).into(),
            front: Some(front).into(),
            scratch,
        }
    }
}

pub(super) struct LaunchOptions<'a> {
    pub(super) foreign: hirsel_core_ids::foreign_settings::ForeignSettings,
    pub(super) compiler_worker: Option<&'a Path>,
    pub(super) compiler_settings: Option<&'a Path>,
    pub(super) compiler_assignments: Vec<&'a str>,
    pub(super) n_place: u64,
    pub(super) n_place_explicit: bool,
    pub(super) describe_mode: bool,
    pub(super) preview_mode: bool,
    pub(super) wake: bool,
    pub(super) install_child: Option<u64>,
    pub(super) move_envelope: Vec<u8>,
    pub(super) dev_store: bool,
    pub(super) install_predecessor: Option<[u8; 32]>,
    pub(super) idle_ms: Option<u64>,
    pub(super) store_id: Option<(u64, u64)>,
    pub(super) witness: Option<u64>,
    pub(super) prefix: usize,
    pub(super) exec_approvals: Vec<&'a [u8]>,
}

pub(super) struct StoreOp<'a> {
    kind: u8,
    pub(super) directory: &'a Path,
}

impl StoreOp<'_> {
    pub(super) fn configure(self, launch: Metadata) -> Metadata {
        launch.with_store_op(self.kind)
    }
}

pub(super) fn parse<'a>(
    argv: impl Iterator<Item = &'a [u8]>,
    config: &OsConfig,
) -> Result<LaunchOptions<'a>, StartupError> {
    let image_allowance = (config.place > 1).then(|| config.place - 1);
    let mut launch_allowance = None;
    let mut describe_mode = false;
    let mut preview_mode = false;
    let mut wake = false;
    let mut install_child = None;
    let mut move_envelope = None;
    let mut dev_store = false;
    let mut install_predecessor = None;
    let mut idle_ms = None;
    let mut store_id = None;
    let mut witness = None;
    let mut prefix = 0;
    use hirsel_core_ids::foreign_settings::{ForeignSettings, HELPER_STACK, WASM_STACK, WIDTH};
    let mut width = None;
    let mut helper_stack = None;
    let mut wasm_stack = None;
    let mut compiler_worker = None;
    let mut compiler_settings = None;
    let mut compiler_assignments = Vec::new();
    let mut exec_approvals = Vec::new();
    for argument in argv {
        if let Some(assignment) = argument.strip_prefix(b"--hirsel-set=") {
            let text = std::str::from_utf8(assignment).map_err(io::Error::other)?;
            let (key, value) = text
                .split_once('=')
                .ok_or_else(|| io::Error::other("expected qualified setting=value"))?;
            let (field, slot) = if key == WIDTH.key {
                (WIDTH, &mut width)
            } else if key == HELPER_STACK.key {
                (HELPER_STACK, &mut helper_stack)
            } else if key == WASM_STACK.key {
                (WASM_STACK, &mut wasm_stack)
            } else {
                return Err(io::Error::other(format!("unknown native host setting {key}")).into());
            };
            let parsed = value
                .parse()
                .map_err(|_| io::Error::other(format!("{key} requires a u64")))?;
            if slot
                .replace(field.check(parsed).map_err(io::Error::other)?)
                .is_some()
            {
                return Err(io::Error::other(format!("repeated setting {key}")).into());
            }
        } else if let Some(worker) = argument.strip_prefix(b"--hirsel-compiler-worker=")
            && config.grant_mask & (1 << super::COMPILER) != 0
        {
            let worker = Path::new(OsStr::from_bytes(worker));
            if !worker.is_absolute() || compiler_worker.replace(worker).is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
        } else if let Some(path) = argument.strip_prefix(b"--hirsel-compiler-settings=") {
            let path = Path::new(OsStr::from_bytes(path));
            if compiler_worker.is_none()
                || !path.is_absolute()
                || compiler_settings.replace(path).is_some()
            {
                return Err(
                    io::Error::other("invalid settings file for compiler designation").into(),
                );
            }
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-compiler-set=") {
            if compiler_worker.is_none() {
                return Err(io::Error::other("compiler setting requires a designation").into());
            }
            compiler_assignments.push(std::str::from_utf8(value).map_err(io::Error::other)?);
        } else if let Some(approval) = argument.strip_prefix(b"--hirsel-exec=")
            && config.exec_bindings_len != 0
        {
            exec_approvals.push(approval);
        } else if argument == b"--hirsel-describe" || argument == b"--hirsel-preview" {
            if describe_mode {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            describe_mode = true;
            preview_mode = argument == b"--hirsel-preview";
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-move-envelope=") {
            if move_envelope.is_some()
                || value.len() > 2 * hirsel_core_ids::launch::MAX_MOVE_ENVELOPE
            {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            move_envelope = Some(prepare_hex_bytes(value)?);
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-install-child=") {
            install_child = Some(
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?,
            );
            prefix += 1;
            break;
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-install-predecessor=") {
            if install_predecessor.is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            install_predecessor = Some(prepare_hex(value)?);
        } else if argument == b"--hirsel-dev-store" {
            dev_store = true;
            prefix += 1;
            break;
        } else if argument == b"--hirsel-wake" {
            if wake {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            wake = true;
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-idle=") {
            if idle_ms.is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let idle = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|idle| *idle != 0)
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            idle_ms = Some(idle);
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-store-id=") {
            let parsed = std::str::from_utf8(value).ok().and_then(|value| {
                if value.len() != 32 || !value.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                let (hi, lo) = value.split_at(16);
                Some((
                    u64::from_str_radix(hi, 16).ok()?,
                    u64::from_str_radix(lo, 16).ok()?,
                ))
            });
            if store_id.is_some() || parsed.is_none() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            store_id = parsed;
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-witness=") {
            if witness.is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            witness = Some(
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|version| *version != 0)
                    .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?,
            );
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-n-place=") {
            let bytes = std::str::from_utf8(value)
                .ok()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            if (config.place != 0 && bytes > config.root_limit)
                || launch_allowance.replace(bytes).is_some()
            {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
        } else {
            break;
        }
        prefix += 1;
    }
    if move_envelope.is_some() && !wake && install_child.is_none() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
    }
    let allowance = launch_allowance.or(image_allowance);
    Ok(LaunchOptions {
        foreign: ForeignSettings {
            helper_width: width.unwrap_or(WIDTH.default),
            helper_stack: helper_stack.unwrap_or(HELPER_STACK.default),
            wasm_stack: wasm_stack.unwrap_or(WASM_STACK.default),
        },
        compiler_worker,
        compiler_settings,
        compiler_assignments,
        n_place: allowance.unwrap_or(hirsel_core_ids::launch::DEFAULT_N_PLACE),
        n_place_explicit: allowance.is_some(),
        describe_mode,
        preview_mode,
        wake,
        install_child,
        move_envelope: move_envelope.unwrap_or_default(),
        dev_store,
        install_predecessor,
        idle_ms,
        store_id,
        witness,
        prefix,
        exec_approvals,
    })
}

impl LaunchOptions<'_> {
    pub(super) fn installing(&self) -> bool {
        self.install_child.is_some() || self.install_predecessor.is_some()
    }

    /// `--hirsel-dry-run DIR` (1), `--hirsel-store-verify DIR` (2) or
    /// `--hirsel-store-repair DIR` (3).
    /// The launch word 20 value and the store
    /// directory the run uses instead of its granted one. Only a `place`
    /// program (one reaching the runner) reads them; any other takes them in
    /// `Args` as written.
    pub(super) fn store_op_path<'b>(
        &self,
        args: &'b [Vec<u8>],
        directories: usize,
        place: bool,
    ) -> Result<Option<StoreOp<'b>>, StartupError> {
        if !place {
            return Ok(None);
        }
        let kind = match args.first().map(Vec::as_slice) {
            Some(b"--hirsel-dry-run") => 1,
            Some(b"--hirsel-store-verify") => 2,
            Some(b"--hirsel-store-repair") => 3,
            _ => return Ok(None),
        };
        let path = args.get(1).map(|value| Path::new(OsStr::from_bytes(value)));
        match path {
            Some(dir)
                if dir.is_absolute()
                    && directories != 0
                    && !self.describe_mode
                    && !self.dev_store
                    && !self.wake
                    && !self.installing() =>
            {
                Ok(Some(StoreOp {
                    kind,
                    directory: dir,
                }))
            }
            _ => Err(io::Error::from_raw_os_error(libc::EINVAL).into()),
        }
    }

    /// `--hirsel-prepare DIR ...` for a `place` program; any other takes the
    /// words in `Args`. Checks the private options' combinations either way.
    pub(super) fn prepare_path<'b>(
        &self,
        args: &'b [Vec<u8>],
        directories: usize,
        place: bool,
    ) -> Result<Option<&'b Path>, StartupError> {
        let prepare_path = if place && args.first().is_some_and(|arg| arg == b"--hirsel-prepare") {
            if self.describe_mode || args.len() != 5 || directories == 0 {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let dir = Path::new(OsStr::from_bytes(&args[1]));
            if !dir.is_absolute() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            Some(dir)
        } else {
            None
        };
        let installing = self.installing();
        if (self.wake && (self.describe_mode || prepare_path.is_some() || installing))
            || (installing && (self.describe_mode || prepare_path.is_some()))
            || (!self.wake && (self.idle_ms.is_some() || self.witness.is_some()))
            || (self.store_id.is_some() && (self.describe_mode || prepare_path.is_some()))
            || (self.install_predecessor.is_some()
                && (self.store_id.is_none() || !self.dev_store || self.install_child.is_some()))
            || (self.dev_store
                && (self.wake || self.describe_mode || prepare_path.is_some() || directories == 0))
        {
            return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
        }
        Ok(prepare_path)
    }
}

pub(crate) fn prepare_hex<const N: usize>(text: &[u8]) -> io::Result<[u8; N]> {
    if text.len() != 2 * N {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&prepare_hex_bytes(text)?);
    Ok(out)
}

type HostStreams = (OwnedFd, OwnedFd);

pub(crate) struct LaunchChannels {
    pub(super) resolver: Option<hirsel_core_net::resolver::Client>,
    pub(super) control: Option<HostStreams>,
}

pub(crate) fn receive_resolver_launch() -> io::Result<LaunchChannels> {
    let resolver = receive_resolver()?;
    let control = receive_host_control(|| match &resolver {
        Some(client) => {
            let stream = client.lifecycle()?;
            stream.set_nonblocking(true)?;
            Ok(stream.into())
        }
        None => connected_stream(4),
    })?;
    Ok(LaunchChannels { resolver, control })
}

pub(super) fn receive_plain_launch() -> io::Result<LaunchChannels> {
    if std::env::var_os(hirsel_core_net::resolver::INSTANCE_ENV).is_some() {
        return Err(hirsel_core_net::resolver::invalid());
    }
    Ok(LaunchChannels {
        resolver: None,
        control: receive_host_control(|| connected_stream(4))?,
    })
}

fn receive_resolver() -> io::Result<Option<hirsel_core_net::resolver::Client>> {
    use hirsel_core_net::resolver::{Client, INSTANCE_ENV, SLOT};
    let Some(value) = std::env::var_os(INSTANCE_ENV) else {
        return Ok(None);
    };
    let instance = value
        .to_str()
        .and_then(hirsel_core_ids::hex::decode)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(hirsel_core_net::resolver::invalid)?;
    let fd = super::startup::take_inherited(SLOT)?;
    Ok(Some(Client::new(
        std::os::unix::net::UnixStream::from(fd),
        instance,
    )))
}

fn receive_host_control(
    receive_control: impl FnOnce() -> io::Result<OwnedFd>,
) -> io::Result<Option<HostStreams>> {
    let Some(control) = std::env::var_os("HIRSEL_CONTROL_FD") else {
        return Ok(None);
    };
    if control != "4" || std::env::var_os("HIRSEL_HOST_PID").is_none() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(Some((
        receive_control()?,
        connected_stream(hirsel_core_ids::launch::FRONT_SESSION_FD)?,
    )))
}

fn connected_stream(slot: i32) -> io::Result<OwnedFd> {
    let fd = super::startup::take_inherited(slot)?;
    // SAFETY: the launcher transfers this slot. The option and address outputs are writable.
    unsafe {
        let mut peer: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&peer) as libc::socklen_t;
        if libc::getpeername(slot, (&raw mut peer).cast(), &mut len) < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut kind = 0i32;
        let mut len = std::mem::size_of_val(&kind) as libc::socklen_t;
        if libc::getsockopt(
            slot,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&raw mut kind).cast(),
            &mut len,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }
        if i32::from(peer.ss_family) != libc::AF_UNIX || kind != libc::SOCK_STREAM {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let flags = libc::fcntl(slot, libc::F_GETFL);
        if flags < 0 || libc::fcntl(slot, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(fd)
}

/// `--hirsel-prepare DIR ATTEMPT IMAGE FATES`: the attempt, the image digest and the fates.
pub(super) fn with_prepare(launch: Metadata, args: &[Vec<u8>]) -> io::Result<Metadata> {
    let fates = prepare_hex_bytes(&args[4])?;
    Ok(launch.with_prepare(prepare_hex(&args[2])?, prepare_hex(&args[3])?, fates))
}

/// Hex of any even length, as the prepare launch passes its fates.
fn prepare_hex_bytes(text: &[u8]) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::from_raw_os_error(libc::EINVAL);
    if text.len() % 2 != 0 {
        return Err(invalid());
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(invalid()),
    };
    text.chunks_exact(2)
        .map(|pair| Ok(digit(pair[0])? * 16 + digit(pair[1])?))
        .collect()
}

pub(super) unsafe fn load_env(
    input: &OsConfig,
    describe_mode: bool,
) -> Result<Option<crate::env::Binding>, StartupError> {
    // SAFETY: the launcher pins the pattern and Secret source tables.
    unsafe {
        let patterns = std::str::from_utf8(bytes(input.env_patterns))
            .ok()
            .and_then(hirsel_core_net::EnvPatterns::parse)
            .ok_or(StartupError::EnvPatterns)?;
        for i in 0..input.secret_grants_len {
            let source = bytes((*input.secret_grants.add(i))[1]);
            if let Ok(source) = std::str::from_utf8(source)
                && let Some(hirsel_core_net::SecretSource::Env(name)) =
                    hirsel_core_net::SecretSource::parse(source)
                && patterns.covers(name)
            {
                return Err(StartupError::EnvSecretOverlap(name.to_owned()));
            }
        }
        Ok((!describe_mode)
            .then(|| crate::env::Binding::new(Box::new(crate::env::Env::snapshot(patterns)))))
    }
}
