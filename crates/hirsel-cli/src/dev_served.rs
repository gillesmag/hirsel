//! The Describe a live dev session's packed Place reported, for `hirsel sdk` and
//! `hirsel call` against one of the session's generations. The session admitted
//! and verified that release when it opened it, so the answer re-proves nothing a
//! cold `pack_host --describe` would.
use super::control::{at_socket, socket_path};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    sync::Arc,
    time::Duration,
};

type Error = Box<dyn std::error::Error>;

/// The control request for the served Describe.
pub(super) const REQUEST: &[u8] = b"describe";
const IO_WAIT: Duration = Duration::from_secs(2);
const NONE: u8 = 0;
const SERVED: u8 = 1;

/// The packed Place module a session serves: its module digest, its allowance and
/// the encoded Describe its Place reported when it opened or published.
#[derive(Clone)]
pub(super) struct Served {
    pub(super) digest: [u8; 32],
    pub(super) n_place: u64,
    pub(super) describe: Arc<[u8]>,
}

/// The control server's answer to [`REQUEST`].
pub(super) fn answer(mut peer: UnixStream, served: Option<Served>) -> io::Result<()> {
    let Some(served) = served else {
        return peer.write_all(&[NONE]);
    };
    peer.write_all(&[SERVED])?;
    peer.write_all(&served.digest)?;
    peer.write_all(&served.n_place.to_be_bytes())?;
    peer.write_all(&served.describe)
}

/// The Describe of the packed Place module at `module` with allowance `n_place`, from
/// the live dev session whose generation it is. `None` when `module` is no dev
/// generation, no session serves its package root, or the session serves it with
/// another allowance: the caller then admits the release itself. A session that
/// serves another release, or none, refuses: the module is not what it serves.
pub(crate) fn describe(module: &Path, n_place: u64) -> Result<Option<Vec<u8>>, Error> {
    if crate::describe::packed_module_recipe(module).is_none() {
        return Ok(None);
    }
    let module = std::path::absolute(module)?;
    let named = |path: &Path, name: &str| path.file_name().is_some_and(|found| found == name);
    let Some(root) = module
        .parent()
        .and_then(Path::parent)
        .filter(|generations| named(generations, "gen"))
        .and_then(Path::parent)
        .filter(|state| named(state, ".hirsel-dev"))
        .and_then(Path::parent)
    else {
        return Ok(None);
    };
    let root = root.canonicalize()?;
    let socket = socket_path(&root)?;
    let mut stream = match at_socket(&socket, |path| UnixStream::connect(path)) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    if hirsel_host_tools::peer_uid(&stream)? != crate::operator::operator_uid() {
        return Err("the dev socket has a different peer UID".into());
    }
    hirsel_host_tools::socket_option(stream.set_read_timeout(Some(IO_WAIT)))?;
    hirsel_host_tools::socket_option(stream.set_write_timeout(Some(IO_WAIT)))?;
    stream.write_all(REQUEST)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut tag = [0u8];
    stream.read_exact(&mut tag)?;
    let wait = format!(
        "wait for the hirsel dev session for {} to finish its reload",
        root.display()
    );
    match tag[0] {
        NONE => {
            return Err(format!("DevSessionUnready: the session serves no release; {wait}").into());
        }
        SERVED => {}
        _ => return Err("the dev session sent a malformed Describe answer".into()),
    }
    let mut header = [0u8; 40];
    stream.read_exact(&mut header)?;
    let digest = hirsel_mod::digest(&std::fs::read(&module)?).0;
    if header[..32] != digest {
        return Err(format!(
            "DevSessionStale: the session serves another release than {}; {wait}",
            module.display()
        )
        .into());
    }
    if u64::from_be_bytes(header[32..].try_into().unwrap()) != n_place {
        return Ok(None);
    }
    let mut describe = Vec::new();
    (&mut stream)
        .take(n_place.saturating_add(1))
        .read_to_end(&mut describe)?;
    if describe.len() as u64 > n_place {
        return Err(crate::describe::DescribeError::ResponseTooLarge.into());
    }
    Ok(Some(describe))
}
