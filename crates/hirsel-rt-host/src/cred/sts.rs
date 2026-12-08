//! The STS `AssumeRoleWithWebIdentity` exchange of a `Cred` source.
use super::*;
use rustls::{
    ClientConfig,
    client::UnbufferedClientConnection,
    pki_types::ServerName,
    unbuffered::{ConnectionState, EncodeError, InsufficientSizeError},
};

/// Appends `value` form-urlencoded: unreserved bytes as they are, others `%XX`.
fn form(out: &mut Vec<u8>, value: &[u8]) {
    for &b in value {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
}

/// The largest custom STS roots file; a longer one is refused unread.
const ROOTS_MAX: u64 = 1024 * 1024;

/// The STS client configuration for `roots` (system roots when absent). Every
/// fetch reads a custom roots file again, bounded by `ROOTS_MAX`, and reuses the
/// configuration, and with it TLS resumption, while the file's bytes stay the same.
fn sts_config(
    roots: Option<&str>,
    workdir: Option<BorrowedFd<'_>>,
) -> Result<Arc<ClientConfig>, Outcome> {
    type Cache = Vec<(Option<String>, Vec<u8>, Arc<ClientConfig>)>;
    static CONFIGS: Mutex<Cache> = Mutex::new(Vec::new());
    let roots_error = || tls_net(crate::net::tls_failure(3, 0));
    let pem = match roots {
        None => Vec::new(),
        Some(path) => {
            let mut pem = Vec::new();
            open_credential_file(path, workdir)
                .and_then(|file| file.take(ROOTS_MAX + 1).read_to_end(&mut pem))
                .map_err(|_| roots_error())?;
            if pem.len() as u64 > ROOTS_MAX {
                return Err(roots_error());
            }
            pem
        }
    };
    let mut configs = CONFIGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = roots.map(str::to_owned);
    if let Some((_, _, config)) = configs.iter().find(|(k, p, _)| *k == key && *p == pem) {
        return Ok(config.clone());
    }
    let store = match roots {
        None => crate::host::trust::system_roots()
            .map_err(|code| io_failure(&std::io::Error::from_raw_os_error(code)))?,
        Some(_) => Arc::new(
            hirsel_core_net::tls::trust(1, &pem)
                .and_then(|(_, store)| store)
                .ok_or_else(roots_error)?,
        ),
    };
    // TLS 1.3 only: its records are opened in this exchange's own buffers.
    let mut config = ClientConfig::builder_with_provider(hirsel_tls::public_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| tls_net(crate::os_tls::protocol_error(e)))?
        .with_root_certificates(store)
        .with_no_client_auth();
    config.enable_secret_extraction = true;
    let config = Arc::new(config);
    // A rotated roots file replaces its earlier configuration.
    configs.retain(|(k, _, _)| *k != key);
    configs.push((key, pem, config.clone()));
    Ok(config)
}

/// STS `AssumeRoleWithWebIdentity`: one `POST /` over TLS verified as the
/// endpoint's name, with the token file's bytes as `WebIdentityToken`.
pub(super) fn assume_role(
    source: &StsSource,
    broker: &crate::host::resolver::Resolver,
    binding: &hirsel_core_net::resolver::Binding,
    deadline: Option<u64>,
    workdir: Option<BorrowedFd<'_>>,
) -> Answer {
    let identity = identity_token(&source.token_path, workdir)?;
    let config = sts_config(source.roots.as_deref(), workdir)?;
    let name = ServerName::try_from(source.host.clone())
        .map_err(|_| tls_net(crate::net::tls_failure(1, 0)))?;
    let connection = UnbufferedClientConnection::new(config, name)
        .map_err(|e| tls_net(crate::os_tls::protocol_error(e)))?;
    let addresses = if let Ok(ip) = source.host.parse() {
        vec![SocketAddr::new(ip, source.port)]
    } else {
        use hirsel_core_net::resolver::Failure;
        // Startup refuses other runs without a resolver; an install or
        // prepare run resolves no names, so its endpoint is Denied, as Net is.
        broker
            .sts(&source.host, binding)
            .ok_or_else(|| net(1))?
            .map_err(|error| match error {
                Failure::Denied => net(1),
                Failure::Resolver(_) => net(NET_UNREACHABLE),
                Failure::Transport(code) => io_failure(&std::io::Error::from_raw_os_error(code)),
            })?
            .into_iter()
            .map(|ip| SocketAddr::new(ip, source.port))
            .collect()
    };
    let tcp = connect(&addresses, deadline)?;

    const FIXED: &[u8] =
        b"Action=AssumeRoleWithWebIdentity&Version=2011-06-15&RoleSessionName=hirsel&RoleArn=";
    const TOKEN_FIELD: &[u8] = b"&WebIdentityToken=";
    let mut body = Zeroizing::new(Vec::with_capacity(
        FIXED.len() + TOKEN_FIELD.len() + 3 * (source.role_arn.len() + identity.len()),
    ));
    body.extend_from_slice(FIXED);
    form(&mut body, source.role_arn.as_bytes());
    body.extend_from_slice(TOKEN_FIELD);
    form(&mut body, &identity);
    drop(identity);
    let host = if source.port == StsSource::PORT {
        source.host.clone()
    } else {
        format!("{}:{}", source.host, source.port)
    };
    let length = body.len().to_string();
    let post = request(&[
        b"POST / HTTP/1.1\r\nHost: ",
        host.as_bytes(),
        b"\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: ",
        length.as_bytes(),
        b"\r\nConnection: close\r\n\r\n",
        &body,
    ]);
    drop(body);
    let (reply, range) = tls_exchange(connection, tcp, source, &post, deadline)?;
    let credentials = element(&reply[range], b"Credentials")?;
    let secret = text(element(credentials, b"SecretAccessKey")?)?;
    if secret.is_empty() {
        return Err(failure(MALFORMED, 0, 0, 0));
    }
    Ok(Fetched {
        key_id: exact(text(element(credentials, b"AccessKeyId")?)?),
        token: exact(text(element(credentials, b"SessionToken")?)?),
        expires_ns: expiry(text(element(credentials, b"Expiration")?)?)?,
        secret: Some(Arc::new(SecretBytes::new(exact(secret)))),
    })
}

/// The largest TLS record on the wire: header, payload and expansion.
const TLS_WIRE: usize = 5 + 16 * 1024 + 2048;

/// One HTTP/1.1 exchange over TLS 1.3. rustls runs the handshake, which
/// carries no key bytes; the records after it are opened in place in
/// `incoming`, which never grows and is zeroed on drop, and copied from there
/// into the reply. (rustls' own record layer decrypts into heap it frees
/// without zeroing.)
fn tls_exchange(
    mut connection: UnbufferedClientConnection,
    mut tcp: TcpStream,
    source: &StsSource,
    request: &[u8],
    deadline: Option<u64>,
) -> Result<(Zeroizing<Vec<u8>>, std::ops::Range<usize>), Outcome> {
    let protocol = |error: rustls::Error| tls_net(crate::os_tls::protocol_error(error));
    let tls = |case| tls_net(crate::net::tls_failure(case, 0));
    let mut incoming = Zeroizing::new(vec![0u8; 2 * TLS_WIRE]);
    let mut used = 0;
    let mut outgoing = Vec::new();
    let send = |tcp: &mut TcpStream, outgoing: &mut Vec<u8>| -> Result<(), Outcome> {
        tcp.set_write_timeout(remaining(deadline)?)
            .map_err(|e| io_failure(&e))?;
        tcp.write_all(outgoing).map_err(|e| io_failure(&e))?;
        outgoing.clear();
        Ok(())
    };
    // Reads more of the stream; false at its end.
    let receive = |tcp: &mut TcpStream, incoming: &mut [u8], used: &mut usize| loop {
        if *used == incoming.len() {
            return Err(tls(4));
        }
        tcp.set_read_timeout(remaining(deadline)?)
            .map_err(|e| io_failure(&e))?;
        match tcp.read(&mut incoming[*used..]) {
            Ok(0) => return Ok(false),
            Ok(n) => {
                *used += n;
                return Ok(true);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(io_failure(&e)),
        }
    };
    loop {
        let status = connection.process_tls_records(&mut incoming[..used]);
        let discard = status.discard;
        let mut more = false;
        let mut ready = false;
        match status.state.map_err(protocol)? {
            ConnectionState::EncodeTlsData(mut data) => {
                let start = outgoing.len();
                let mut room = TLS_WIRE;
                loop {
                    outgoing.resize(start + room, 0);
                    match data.encode(&mut outgoing[start..]) {
                        Ok(n) => break outgoing.truncate(start + n),
                        Err(EncodeError::InsufficientSize(InsufficientSizeError {
                            required_size,
                        })) => room = required_size,
                        Err(_) => return Err(tls(4)),
                    }
                }
            }
            ConnectionState::TransmitTlsData(data) => {
                send(&mut tcp, &mut outgoing)?;
                data.done();
            }
            ConnectionState::WriteTraffic(_) => ready = true,
            ConnectionState::BlockedHandshake => more = true,
            ConnectionState::PeerClosed | ConnectionState::Closed => return Err(tls(5)),
            _ => return Err(tls(4)),
        }
        incoming.copy_within(discard..used, 0);
        used -= discard;
        if ready {
            break;
        }
        if more && !receive(&mut tcp, &mut incoming, &mut used)? {
            return Err(tls(5));
        }
    }
    let auth = if source.roots.is_some() {
        hirsel_tls::PeerAuth::PrivatePkix
    } else {
        hirsel_tls::PeerAuth::PublicPkix
    };
    hirsel_tls::PeerEvidence::from_tls(
        &connection,
        hirsel_tls::TlsProfile::PublicWeb1,
        auth,
        Some(source.host.clone()),
    )
    .map_err(|_| tls(4))?
    .trace();
    let mut records = crate::os_tls::OwnedRecords::new(connection).map_err(tls_net)?;
    records.seal(&mut outgoing, request).map_err(tls_net)?;
    send(&mut tcp, &mut outgoing)?;
    let mut reply = Reply::new();
    while !reply.whole() {
        match records.open(&mut incoming[..used]).map_err(tls_net)? {
            Some((len, opened)) => {
                match opened {
                    crate::os_tls::Opened::Data(range) => reply.append(&incoming[range])?,
                    crate::os_tls::Opened::Control => {}
                    crate::os_tls::Opened::Closed => break,
                }
                incoming.copy_within(len..used, 0);
                used -= len;
            }
            // The stream ended with no close_notify, short of the reply.
            None if !receive(&mut tcp, &mut incoming, &mut used)? => return Err(tls(6)),
            None => {}
        }
    }
    reply.body()
}
