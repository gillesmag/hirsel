#[derive(Clone, Copy, Debug)]
enum Tamper {
    Checkpoint,
    Proof,
    Entry,
}

type Committed = BTreeMap<String, (u64, Root)>;

#[derive(Default)]
struct State {
    connections: usize,
    submissions: usize,
    lose_enrollment_reply: bool,
    forge_signing_key: Option<String>,
    discovery_subject: Option<Value>,
    posts: Vec<String>,
    /// Each authorized submission's subject, intent bytes and proof.
    signed: Vec<(Value, Vec<u8>, String)>,
    /// Each GitHub token request's audience and authorization, and the token minted.
    tokens: Vec<(String, String, String)>,
    committed: Committed,
    intent: BTreeMap<String, Vec<u8>>,
    rows: Vec<Vec<u8>>,
    status_rows: Vec<Vec<u8>>,
    corrupt_status_bundle: bool,
    cache_checkpoints: bool,
    checkpoint_unavailable: bool,
    stale_checkpoints: BTreeMap<&'static str, Vec<u8>>,
    frames: BTreeMap<String, Vec<u8>>,
    exact_chain: bool,
    misdirect_hint: bool,
    hint_error: Option<u16>,
    fail: bool,
    tamper: Option<Tamper>,
    refusal: Option<(u16, Vec<u8>)>,
    enroll_document: String,
    /// The `_hirsel` TXT line each resolver sees: Cloudflare, then Google.
    dns_line: [String; 2],
    evidence: BTreeMap<String, Vec<u8>>,
    /// Each member's verified G-51 docs payload, from the submission trailer.
    docs: BTreeMap<String, Vec<u8>>,
}

impl State {
    fn snapshot(&self) -> (Vec<String>, Committed) {
        (self.posts.clone(), self.committed.clone())
    }

    /// The scope's generation and grants.
    fn scope(&self) -> Option<(u64, Vec<Value>)> {
        let mut state = None;
        for row in &self.rows {
            let row: Value = serde_json::from_slice(row).unwrap();
            match row[0].as_str().unwrap() {
                "scope-bind" => state = Some((1, row[2].as_array().unwrap().clone())),
                "scope-rebind" => {
                    let generation = row[2].as_str().unwrap().parse::<u64>().unwrap();
                    state = Some((generation + 1, row[3].as_array().unwrap().clone()));
                }
                "release" => {}
                tag => panic!("unexpected release-log entry {tag}"),
            }
        }
        state
    }

    /// A GitHub Actions token for the requested audience, claiming registry.md's example job.
    fn token(&mut self, query: &str, authorization: String) -> (u16, Vec<u8>) {
        let audience = query
            .strip_prefix("api-version=2.0&audience=")
            .map(percent_decoded)
            .unwrap_or_else(|| panic!("unexpected token request {query}"));
        let token = jws(&json!({
            "iss": "https://token.actions.githubusercontent.com",
            "aud": audience,
            "repository": "acme/build",
            "repository_id": "123",
            "workflow_ref": "acme/build/.github/workflows/publish.yml@refs/tags/release-12",
            "environment": "release",
        }));
        self.tokens.push((audience, authorization, token.clone()));
        (
            200,
            serde_json::to_vec(&json!({"count": 1, "value": token})).unwrap(),
        )
    }

    fn post(&mut self, authority: &str, mut body: &[u8]) -> (u16, Vec<u8>) {
        self.submissions += 1;
        if let Some(refusal) = self.refusal.take() {
            return refusal;
        }
        let metadata = item(&mut body);
        let parsed: [Value; 5] = serde_json::from_slice(metadata).unwrap();
        assert_eq!(metadata, serde_json::to_vec(&parsed).unwrap());
        let [intent, subject, proof, frame_roots, children] = parsed;
        let signed = serde_json::to_vec(&intent).unwrap();
        if matches!(
            intent[2].as_str(),
            Some("retire" | "reinstate" | "advise" | "takedown")
        ) {
            assert_eq!(frame_roots, json!([]));
            assert_eq!(children, json!([]));
            return self.post_status(authority, intent, subject, proof, body);
        }
        if intent[2] == "scope-rebind" {
            assert!(body.is_empty());
            assert_eq!(frame_roots, json!([]));
            assert_eq!(children, json!([]));
            let (generation, grants) = self.scope().unwrap();
            assert_eq!(intent[0], "hirsel-intent-v1");
            assert_eq!(intent[1], format!("https://{authority}"));
            assert_eq!(intent[3], "fixture.test");
            assert_eq!(intent[4], generation.to_string());
            assert!(intent[5].is_null());
            assert!(grants.contains(&json!(["owner", subject])));
            let key = BASE64.decode(subject[1].as_str().unwrap()).unwrap();
            let signature = BASE64.decode(proof.as_str().unwrap()).unwrap();
            UnparsedPublicKey::new(&ED25519, &key)
                .verify(&signed, &signature)
                .unwrap();
            let digest = crate::registry_laws::hex(&Sha256::digest(&signed));
            let index = self.rows.len();
            self.rows.push(
                serde_json::to_vec(&json!([
                    "scope-rebind",
                    "fixture.test",
                    intent[4],
                    intent[6],
                    "100",
                    [subject, digest, null, proof],
                ]))
                .unwrap(),
            );
            return (
                200,
                serde_json::to_vec(&json!([
                    format!("{authority}/log"),
                    index.to_string(),
                    (index + 1).to_string(),
                    null,
                ]))
                .unwrap(),
            );
        }
        if intent[2] == "enroll" {
            assert_eq!(frame_roots, json!([]));
            assert_eq!(children, json!([]));
            return self.post_enrollment(authority, intent, subject, proof, body);
        }
        assert_eq!(intent[6][0], "publish-v4");
        let member = intent[6][1]
            .as_str()
            .unwrap()
            .strip_prefix("fixture.test/")
            .unwrap()
            .strip_suffix("@1")
            .unwrap()
            .to_owned();
        let (generation, grants) = self.scope().expect("publish requires enrollment");
        assert!(intent[6][6].is_null());
        // registry.md §1's publish row: an owner, or a publisher for every package or this one.
        let permitted = grants.iter().any(|grant| {
            grant[1] == subject
                && (grant[0] == "owner"
                    || grant[2].is_null()
                    || grant[2].as_array().unwrap().contains(&json!(member)))
        });
        if intent[4] != generation.to_string() || !permitted {
            return (403, br#"["authority","no grant"]"#.to_vec());
        }
        let proof = proof.as_str().unwrap().to_owned();
        if subject[0] == "ed25519"
            && let Some(signature) = hirsel_pkg_registry::registry_verify::decode_base64(&proof)
            && signature.len() == 64
        {
            let key =
                hirsel_pkg_registry::registry_verify::decode_base64(subject[1].as_str().unwrap())
                    .unwrap();
            UnparsedPublicKey::new(&ED25519, &key)
                .verify(&signed, &signature)
                .unwrap();
        }
        if subject[0] == "ml-dsa-65" {
            let public = BASE64.decode(subject[1].as_str().unwrap()).unwrap();
            let signature = BASE64.decode(&proof).unwrap();
            assert!(hirsel_core_net::mldsa65::verify_mldsa65(
                &public, &signed, &signature
            ));
        }
        self.signed
            .push((subject.clone(), signed.clone(), proof.clone()));
        let member = member.as_str();
        let frame = item(&mut body);
        let roots = frame_roots.as_array().unwrap();
        assert!(
            roots[1..]
                .windows(2)
                .all(|pair| pair[0].as_str() < pair[1].as_str())
        );
        let exact_frames = roots[1..]
            .iter()
            .map(|value| {
                let digest = value.as_str().unwrap();
                let frame = item(&mut body);
                let (root, library) = hirsel_pkg::package_content::Library::read_frame(
                    frame,
                    Some(frame.len() as u64),
                )
                .unwrap();
                assert_eq!(digest, crate::registry_laws::hex(&root.0));
                let previous = &self.frames[digest];
                let (_, logged) = hirsel_pkg::package_content::Library::read_frame(
                    &previous[..],
                    Some(previous.len() as u64),
                )
                .unwrap();
                assert_eq!(library.encoded, logged.encoded);
                (root, library)
            })
            .collect::<Vec<_>>();
        // registry.md §3: a signed docs digest is followed by exactly its payload.
        let docs = intent[6][8].as_str().map(|_| item(&mut body).to_vec());
        assert!(
            body.is_empty(),
            "all submitted frames and the optional docs must be declared in metadata"
        );
        let size = zstd_safe::get_frame_content_size(frame).unwrap().unwrap();
        let mut expanded = vec![0; size as usize];
        assert_eq!(
            zstd_safe::decompress(expanded.as_mut_slice(), frame).unwrap(),
            size as usize
        );
        let (root, library) =
            hirsel_pkg::package_content::Library::read_frame(frame, Some(frame.len() as u64))
                .unwrap();
        assert_eq!(library.encoded.as_ref(), expanded);
        assert_eq!(root, Root::of(&expanded));
        if let Some(payload) = docs {
            let signed_digest = DocsDigest::parse(intent[6][8].as_str().unwrap()).unwrap();
            PackageDocs::verify(signed_digest, root, &payload).unwrap();
            self.docs.insert(member.to_owned(), payload);
        } else {
            assert!(intent[6][8].is_null(), "{intent}");
        }
        let digest = hirsel_core_ids::hex::encode(&root.0);
        let content = Content::decode_as(&bytes::Bytes::copy_from_slice(&expanded), false).unwrap();
        assert_eq!(content.id.to_string(), format!("fixture.test/{member}@1"));
        assert_eq!(content.version.to_string(), "1.2.3");
        assert_eq!(roots[0], digest);
        let supplied: BTreeSet<_> = exact_frames.iter().map(|(root, _)| *root).collect();
        assert!(!supplied.contains(&root));
        if !self.exact_chain {
            assert!(exact_frames.is_empty());
        }
        assert_eq!(
            intent,
            json!([
                "hirsel-intent-v1",
                format!("https://{authority}"),
                "publish",
                "fixture.test",
                generation.to_string(),
                digest,
                [
                    "publish-v4",
                    format!("fixture.test/{member}@1"),
                    "1.2.3",
                    "0.6.0",
                    intent[6][4].as_str().expect("description text"),
                    SOURCE,
                    null,
                    match member {
                        "base" => json!([]),
                        "left" | "right" => json!([["base", []]]),
                        "root" if self.exact_chain => json!([["left", ["Clock", "Net"]]]),
                        "root" => json!([["left", ["Clock", "Net"]], ["right", []]]),
                        _ => panic!("unexpected member {member}"),
                    },
                    intent[6][8],
                ],
            ])
        );
        let description = intent[6][4].clone();
        let intent = signed;
        if let Some(prior) = self.intent.get(member)
            && prior != &intent
        {
            return (
                409,
                br#"["label-conflict","the label already has another intent"]"#.to_vec(),
            );
        }
        self.intent.insert(member.to_owned(), intent.clone());

        let direct = match member {
            "base" => &[][..],
            "left" | "right" => &["base"][..],
            "root" if self.exact_chain => &["left"][..],
            "root" => &["left", "right"][..],
            _ => panic!("unexpected member {member}"),
        };
        let closure = match member {
            "root" if self.exact_chain => &["base", "left"][..],
            "root" => &["base", "left", "right"][..],
            _ => direct,
        };
        assert_eq!(content.bindings.len(), direct.len());
        for dep in direct {
            let (id, binding) = &content.bindings[*dep];
            assert_eq!(id.to_string(), format!("fixture.test/{dep}@1"));
            let root = self.committed[*dep].1;
            if self.exact_chain {
                assert_eq!(*binding, Binding::Exact(root), "{member} -> {dep}");
            } else {
                assert_eq!(
                    *binding,
                    Binding::Floor {
                        tested: root,
                        minor: 2,
                        patch: 3
                    },
                    "{member} -> {dep}"
                );
            }
        }
        if self.exact_chain {
            let expected_frames: BTreeSet<_> =
                closure.iter().map(|dep| self.committed[*dep].1).collect();
            assert_eq!(supplied, expected_frames);
            local_git::check_on_receiving_worker(&library, &exact_frames);
        }
        let expected = closure
            .iter()
            .filter(|dep| !supplied.contains(&self.committed[**dep].1))
            .map(|dep| {
                let (index, root) = self.committed[*dep];
                (
                    root,
                    json!([
                        format!("fixture.test/{dep}@1"),
                        "1.2.3",
                        hirsel_core_ids::hex::encode(&root.0),
                        index.to_string()
                    ]),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(children, json!(expected.into_values().collect::<Vec<_>>()));
        self.posts.push(member.to_owned());
        if member == "right" && self.fail {
            self.fail = false;
            return (503, b"[\"unavailable\"]".to_vec());
        }
        let intent_digest = hirsel_core_ids::hex::encode(&Sha256::digest(&intent));
        let index = if let Some((index, prior)) = self.committed.get(member) {
            assert_eq!(*prior, root);
            *index
        } else {
            let index = self.rows.len() as u64;
            self.committed.insert(member.to_owned(), (index, root));
            self.frames.insert(digest.clone(), frame.to_vec());
            let facts = serde_json::to_vec(&json!({
                "interface":{"modules":[{"items":[{"kind":"function","name":"one"}]}]},
                "authority":{"reached":{}},
            }))
            .unwrap();
            let facts_digest = hirsel_core_ids::hex::encode(&Sha256::digest(&facts));
            self.evidence.insert(facts_digest.clone(), facts);
            self.rows.push(
                serde_json::to_vec(&json!([
                    "release",
                    content.id.to_string(),
                    "1.2.3",
                    "0.6.0",
                    digest,
                    description,
                    SOURCE,
                    "100",
                    generation.max(1).to_string(),
                    "aa".repeat(32),
                    facts_digest,
                    frame.len().to_string(),
                    if subject[0] == "oidc" {
                        json!([
                            subject,
                            intent_digest,
                            hirsel_core_ids::hex::encode(&Sha256::digest(&proof)),
                            null
                        ])
                    } else {
                        json!([subject, intent_digest, null, proof])
                    },
                ]))
                .unwrap(),
            );
            index
        };
        (
            200,
            serde_json::to_vec(&json!([
                format!("{authority}/log"),
                index.to_string(),
                (index + 1).to_string(),
                digest
            ]))
            .unwrap(),
        )
    }

    fn get(&self, authority: &str, path: &str) -> (u16, Vec<u8>) {
        match path {
            "/log/checkpoint" if self.checkpoint_unavailable => return (503, Vec::new()),
            "/orgs/acme" | "/acme.keys" => return (404, Vec::new()),
            "/users/acme" => return (200, br#"{"id":2,"bio":""}"#.to_vec()),
            "/users/acme/ssh_signing_keys" => {
                return (
                    200,
                    json!([{"key":self.forge_signing_key}])
                        .to_string()
                        .into_bytes(),
                );
            }
            _ => (),
        }
        if path == "/.well-known/hirsel-enroll" {
            return if self.enroll_document.is_empty() {
                (404, Vec::new())
            } else {
                (200, self.enroll_document.as_bytes().to_vec())
            };
        }
        // Each resolver's live answer shape: Cloudflare quotes the
        // character-strings and drops the root dot; Google keeps it bare.
        let resolver = if path.starts_with("/dns-query?") {
            Some((&self.dns_line[0], "_hirsel.fixture.test", true))
        } else if path.starts_with("/resolve?") {
            Some((&self.dns_line[1], "_hirsel.fixture.test.", false))
        } else {
            None
        };
        if let Some((line, name, quoted)) = resolver {
            let question = json!([{"name":name,"type":16}]);
            if line.is_empty() {
                return (
                    200,
                    json!({"Status":3,"TC":false,"Question":question})
                        .to_string()
                        .into_bytes(),
                );
            }
            let data = if quoted {
                format!("\"{line}\"")
            } else {
                line.clone()
            };
            let answer = json!([{"name":name,"type":16,"TTL":120,"data":data}]);
            return (
                200,
                json!({"Status":0,"TC":false,"Question":question,"Answer":answer})
                    .to_string()
                    .into_bytes(),
            );
        }
        if let Some(digest) = path.strip_prefix("/e/") {
            return self
                .evidence
                .get(digest)
                .cloned()
                .map_or((404, Vec::new()), |bytes| (200, bytes));
        }
        if path.starts_with("/status/") {
            return self.status_object(authority, path);
        }
        if let Some(member) = path.strip_prefix("/versions/fixture.test/") {
            if member == "base"
                && let Some(status) = self.hint_error
            {
                return (status, Vec::new());
            }
            let Some(&(index, _)) = self.committed.get(member) else {
                return (404, Vec::new());
            };
            let row: Value = serde_json::from_slice(&self.rows[index as usize]).unwrap();
            let index = index + u64::from(member == "base" && self.misdirect_hint);
            return (
                200,
                serde_json::to_vec(&json!([[
                    row[2],
                    row[3],
                    index.to_string(),
                    (index + 1).to_string()
                ]]))
                .unwrap(),
            );
        }
        if let Some(root) = path
            .strip_prefix("/c/")
            .and_then(|p| p.strip_suffix(".zst"))
        {
            return (200, self.frames[root].clone());
        }
        let count = self.rows.len();
        if path == "/log/checkpoint" {
            let mut checkpoint = note(
                authority,
                Log::Release,
                count as u64,
                merkle(&self.rows),
                None,
            );
            if count > 1 && matches!(self.tamper, Some(Tamper::Checkpoint)) {
                checkpoint[0] = b'X';
            }
            return (200, checkpoint);
        }
        if let Some(size) = path
            .strip_prefix("/log/heads/")
            .and_then(|size| size.parse::<usize>().ok())
            && size <= count
        {
            return (
                200,
                note(
                    authority,
                    Log::Release,
                    size as u64,
                    merkle(&self.rows[..size]),
                    None,
                ),
            );
        }
        for size in 1..=count {
            if path == format!("/log/tile/entries/000.p/{size}") {
                let mut bytes = bundle(&self.rows[..size]);
                if size > 1 && matches!(self.tamper, Some(Tamper::Entry)) {
                    *bytes.last_mut().unwrap() ^= 1;
                }
                return (200, bytes);
            }
            if path == format!("/log/tile/0/000.p/{size}") {
                let mut bytes: Vec<_> = self.rows[..size]
                    .iter()
                    .flat_map(|row| merkle(std::slice::from_ref(row)))
                    .collect();
                if size > 1 && matches!(self.tamper, Some(Tamper::Proof)) {
                    *bytes.last_mut().unwrap() ^= 1;
                }
                return (200, bytes);
            }
        }
        panic!("unexpected GET {path}");
    }
}

fn item<'a>(body: &mut &'a [u8]) -> &'a [u8] {
    let (length, tail) = body.split_at(4);
    let (item, tail) = tail.split_at(u32::from_be_bytes(length.try_into().unwrap()) as usize);
    *body = tail;
    item
}

struct Peer {
    authority: String,
    state: Arc<Mutex<State>>,
    stop: Option<mpsc::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Peer {
    fn start() -> Self {
        let cert = include_bytes!("../../../../hirsel-core-rt/testdata/tls/sts.pem");
        let key = include_bytes!("../../../../hirsel-core-rt/testdata/tls/sts.key.pem");
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(cert).unwrap()],
                PrivateKeyDer::from_pem_slice(key).unwrap(),
            )
            .unwrap(),
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let authority = format!("localhost:{}", listener.local_addr().unwrap().port());
        let serve_authority = authority.clone();
        let state = Arc::new(Mutex::new(State {
            fail: true,
            ..State::default()
        }));
        let serve_state = state.clone();
        let (stop, stopped) = mpsc::channel();
        let worker = thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let mut state = serve_state.lock().unwrap();
                        serve(socket, &config, &serve_authority, &mut state).unwrap();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if stopped.recv_timeout(Duration::from_millis(5))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                        {
                            break;
                        }
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        });
        Self {
            authority,
            state,
            stop: Some(stop),
            worker: Some(worker),
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.stop.take();
        let result = self.worker.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

fn serve(
    socket: TcpStream,
    config: &Arc<rustls::ServerConfig>,
    authority: &str,
    state: &mut State,
) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_nonblocking(false)?;
    let connection = rustls::ServerConnection::new(config.clone()).unwrap();
    let mut stream = BufReader::new(rustls::StreamOwned::new(connection, socket));
    let mut line = String::new();
    match stream.read_line(&mut line) {
        // A plaintext probe of an ephemeral port on a shared host is not a registry request.
        Err(error)
            if error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<rustls::Error>())
                == Some(&rustls::Error::InvalidMessage(
                    rustls::InvalidMessage::InvalidContentType,
                )) =>
        {
            return Ok(());
        }
        result => result?,
    };
    state.connections += 1;
    let request = line.clone();
    let mut size = 0;
    let mut content_type = String::new();
    let mut authorization = String::new();
    let mut no_cache = false;
    loop {
        line.clear();
        if stream.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => size = value.trim().parse().unwrap(),
            "content-type" => content_type = value.trim().to_owned(),
            "authorization" => authorization = value.trim().to_owned(),
            "cache-control" => no_cache = value.trim() == "no-cache",
            _ => {}
        }
    }
    let (status, response) = if request == "POST /v1/submit HTTP/1.1\r\n" {
        assert_eq!(content_type, "application/octet-stream");
        let mut body = vec![0; size];
        stream.read_exact(&mut body)?;
        if !state.cache_checkpoints {
            state.post(authority, &body)
        } else {
            let (release_path, status_path) = ("/log/checkpoint", "/status/checkpoint");
            let (_, release) = state.get(authority, release_path);
            let (_, status) = state.get(authority, status_path);
            let result = state.post(authority, &body);
            if result.0 == 200 {
                let receipt: Value = serde_json::from_slice(&result.1).unwrap();
                let (path, old) = if receipt[0].as_str().unwrap().ends_with("/status") {
                    (status_path, status)
                } else {
                    (release_path, release)
                };
                state.stale_checkpoints.insert(path, old);
            }
            result
        }
    } else if request == "POST /v1/discovery/subject_scopes HTTP/1.1\r\n" {
        assert_eq!(content_type, "application/json");
        let mut body = vec![0; size];
        stream.read_exact(&mut body)?;
        let wanted = state.discovery_subject.as_ref().unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"fingerprint": wanted["fingerprint"]})
        );
        (200, serde_json::to_vec(wanted).unwrap())
    } else {
        let path = request
            .strip_prefix("GET ")
            .unwrap()
            .split_once(' ')
            .unwrap()
            .0;
        match path.strip_prefix("/token?") {
            Some(query) => state.token(query, authorization),
            None if state.cache_checkpoints && no_cache => {
                assert!(matches!(path, "/log/checkpoint" | "/status/checkpoint"));
                state.stale_checkpoints.remove(path);
                state.get(authority, path)
            }
            None => match state.stale_checkpoints.get(path) {
                Some(stale) => (200, stale.clone()),
                None => state.get(authority, path),
            },
        }
    };
    let stream = stream.get_mut();
    let retry = if matches!(status, 429 | 503) {
        "Retry-After: 23\r\n"
    } else {
        ""
    };
    write!(
        stream,
        "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\n{retry}Connection: close\r\n\r\n",
        response.len()
    )?;
    stream.write_all(&response)?;
    stream.flush()
}

// RFC 4648, MSB first. Lay out individual bits independently of the client's
// streaming encoder before mapping each five-bit group to its alphabet.
fn fixture_base32(bytes: &[u8]) -> String {
    (0..(bytes.len() * 8).div_ceil(5))
        .map(|group| {
            let digit = (group * 5..(group + 1) * 5).fold(0, |digit, bit| {
                let value = bytes
                    .get(bit / 8)
                    .map_or(0, |byte| (byte >> (7 - bit % 8)) & 1);
                (digit << 1) | value
            });
            b"abcdefghijklmnopqrstuvwxyz234567"[usize::from(digit)] as char
        })
        .collect()
}
