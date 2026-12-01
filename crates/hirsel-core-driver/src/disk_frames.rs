use super::*;

/// Each stored kind of a content store against its hand-built frame: a record
/// is `HCORE VERSION origin payload len check address`, a selection `address
/// check`, and a blob its plain bytes under the checksum its referrer holds
/// (each check the xxh3-64 of what precedes it). Every flipped byte, the
/// checksum field's included, every power-loss shape (short, zero-filled,
/// missing) and another blob's whole bytes at its name read as nothing; the
/// whole frame reads back. An executable's link slot (`slots`) is checked
/// the same way: its image damaged, or swapped for its own debug file's
/// bytes, is a miss, so the build links again rather than run it. Bug: a read
/// that skips the blob or slot check.
#[test]
fn damaged_disk_bytes_are_a_miss() {
    use sha2::Digest;
    use twox_hash::XxHash3_64;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::cas(dir.path()).unwrap();
    let payload = b"published payload";
    let mut record = b"HCORE\0\0\0".to_vec();
    record.extend(crate::store::VERSION.to_le_bytes());
    record.extend([0; 32]);
    record.extend(payload);
    record.extend((payload.len() as u64).to_le_bytes());
    let key = ContentHash(sha2::Sha256::digest(&record).into());
    record.extend(XxHash3_64::oneshot(&record).to_le_bytes());
    record.extend(key.0);
    assert_eq!(store.put(payload).unwrap(), key);
    assert_eq!(std::fs::read(store.path(key)).unwrap(), record);
    let mut selection = key.0.to_vec();
    selection.extend(b"live");
    selection.extend(XxHash3_64::oneshot(&selection).to_le_bytes());
    store.select("live", key).unwrap();
    let live = store.selection_path("live");
    assert_eq!(std::fs::read(&live).unwrap(), selection);
    let object = b"\x7fELF object bytes".as_slice();
    let bare = store.put_blob(object).unwrap();
    assert_eq!(
        bare.address.0,
        <[u8; 32]>::from(sha2::Sha256::digest(object))
    );
    assert_eq!(bare.check, XxHash3_64::oneshot(object));
    let other = b"\x7fELF other bytes".as_slice();
    store.put_blob(other).unwrap();
    let image = b"\x7fELF linked image".as_slice();
    let debug = b"\x7fELF detached debug".as_slice();
    let link_key = ContentHash::of_bytes(b"link key");
    use crate::native_debug::detached::{NativeImage, slots};
    let mut linked = NativeImage::new(image.to_vec().into(), debug.to_vec(), 0);
    slots::keep(Some(dir.path()), link_key, &mut linked).unwrap();
    let swaps = |kind: &str| match kind {
        "blob" => Some(other),
        "executable" => Some(debug),
        _ => None,
    };
    let kinds: [(&str, PathBuf, &[u8], &dyn Fn() -> bool); 4] = [
        ("record", store.path(key), &record, &|| {
            store.get(key).unwrap().is_some()
        }),
        ("selection", live, &selection, &|| {
            store.selection("live").unwrap() == Some(key)
        }),
        ("blob", store.blob_path(bare.address), object, &|| {
            store.get_blob(bare).unwrap().is_some()
        }),
        (
            "executable",
            slots::root(dir.path())
                .join(link_key.to_string())
                .join("image"),
            image,
            &|| {
                // Any image at all is a hit: a damaged one that loads would
                // be run. The whole read's bytes are checked below.
                slots::load(dir.path(), link_key).unwrap().is_some()
            },
        ),
    ];
    for (kind, path, good, reads) in kinds {
        let write = |bytes: &[u8]| std::fs::write(&path, bytes).unwrap();
        for at in 0..good.len() {
            let mut damaged = good.to_vec();
            damaged[at] ^= 1;
            write(&damaged);
            assert!(!reads(), "{kind}: byte {at}");
        }
        for len in 0..good.len() {
            write(&good[..len]);
            assert!(!reads(), "{kind}: {len} bytes");
        }
        write(&vec![0; good.len()]);
        assert!(!reads(), "{kind}: zero-filled");
        if let Some(swapped) = swaps(kind) {
            write(swapped);
            assert!(!reads(), "{kind}: another blob's bytes");
        }
        std::fs::remove_file(&path).unwrap();
        assert!(!reads(), "{kind}: missing");
        write(good);
        assert!(reads(), "{kind}: whole");
    }
    assert_eq!(store.get(key).unwrap().unwrap(), payload);
    assert_eq!(store.get_blob(bare).unwrap().unwrap(), object);
    let loaded = slots::load(dir.path(), link_key).unwrap().unwrap();
    assert!(*loaded.bytes == image && loaded.debug == debug);
}

/// G4: a store keeps at most `slots::CAPACITY` linked images, the most
/// recently used. Twelve distinct links, with the first linked image hit
/// again after the eighth, leave exactly the hit one and the last seven by
/// hand: images 0, 5..=11. Bugs: a slot set that grows without bound (each
/// image 11-58 MiB), or eviction by write time that drops a hot image.
#[test]
fn link_slots_keep_the_most_recently_used() {
    use crate::native_debug::detached::{NativeImage, slots};
    let dir = tempfile::tempdir().unwrap();
    let key = |n: u8| ContentHash::of_bytes(&[b'k', n]);
    let mtime = |n: u8| {
        std::fs::metadata(slots::root(dir.path()).join(key(n).to_string()))
            .unwrap()
            .modified()
            .unwrap()
    };
    // Each use is repeated until its slot is strictly the newest: the
    // filesystem clock is coarse.
    let mut newest = None;
    for n in 0..12u8 {
        let mut image = NativeImage::new(vec![0x7f, n].into(), vec![n], 0);
        slots::keep(Some(dir.path()), key(n), &mut image).unwrap();
        while newest.is_some_and(|m| mtime(n) <= mtime(m)) {
            slots::keep(Some(dir.path()), key(n), &mut image).unwrap();
        }
        newest = Some(n);
        if n == 7 {
            assert!(slots::load(dir.path(), key(0)).unwrap().is_some());
            while mtime(0) <= mtime(7) {
                assert!(slots::load(dir.path(), key(0)).unwrap().is_some());
            }
            newest = Some(0);
        }
    }
    let kept: Vec<u8> = (0..12)
        .filter(|&n| {
            slots::load(dir.path(), key(n))
                .unwrap()
                .is_some_and(|image| *image.bytes == [0x7f, n] && image.debug == [n])
        })
        .collect();
    assert_eq!(kept, [0, 5, 6, 7, 8, 9, 10, 11]);
}

/// A loopback HTTP cache: `GET`, `HEAD` and `PUT` of the paths in `files`,
/// one request per connection, each answered on its own thread after
/// `serve.latency`, a `PUT` with `serve.put`. Its base URL.
type Files = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>;
#[derive(Clone, Copy)]
struct Serve {
    latency: std::time::Duration,
    /// The status line a `PUT` gets; only `200 OK` stores the body.
    put: &'static str,
}
impl Default for Serve {
    fn default() -> Self {
        Self {
            latency: std::time::Duration::ZERO,
            put: "200 OK",
        }
    }
}
fn remote_fixture(files: Files, serve: Serve) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let files = files.clone();
            std::thread::spawn(move || answer(stream.unwrap(), &files, serve));
        }
    });
    fn answer(stream: std::net::TcpStream, files: &Files, serve: Serve) {
        {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut words = line.split_whitespace();
            let (method, path) = (words.next().unwrap().to_owned(), words.next().unwrap());
            let path = path.trim_start_matches('/').to_owned();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            std::thread::sleep(serve.latency);
            let mut files = files.lock().unwrap();
            let (status, body) = match (method.as_str(), files.get(&path)) {
                ("PUT", _) if serve.put != "200 OK" => (serve.put, Vec::new()),
                ("PUT", _) => {
                    files.insert(path, body);
                    ("200 OK", Vec::new())
                }
                ("GET", Some(bytes)) => ("200 OK", bytes.clone()),
                ("HEAD", Some(_)) => ("200 OK", Vec::new()),
                _ => ("404 Not Found", Vec::new()),
            };
            drop(files);
            let mut stream = reader.into_inner();
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            if method != "HEAD" {
                stream.write_all(&body).unwrap();
            }
        }
    }
    url
}

/// A remote cache's bytes and records against the signed-record frame
/// (`store::signed`): a part record signed by a listed key, whose object
/// blob the remote serves under its SHA-256, is a hit whose object is the
/// builder's bytes. A blob whose bytes are another's (same length), a record
/// with no signature or a zero one, one signed by a key the user did not
/// list (under its own id, or claiming the listed key's), and one validly
/// signed by the listed key for any kind tag but the requested one (no tag
/// exists for an executable or a test verdict, so tags 4 and 5 are among
/// them) are misses that keep no blob in `o/`, and no record in `r/` but
/// the listed key's record whose blob was refused. Bug: a read that
/// uses received bytes before hashing them, or a record before checking
/// its signer, signature and kind.
#[test]
fn remote_bytes_and_records_are_used_only_when_they_check() {
    use crate::store::remote::Remote;
    use crate::store::signed::{self, Builder, Kind};
    use hirsel_core_net::key_wrap;
    let listed = key_wrap::ed25519_generate();
    let unlisted = key_wrap::ed25519_generate();
    let builder = |pkcs8: &[u8]| Builder::new(key_wrap::ed25519_public(pkcs8).unwrap());
    let sign = |pkcs8: &[u8], signer: ContentHash, tag: u8, key, blobs: &[_], payload: &[u8]| {
        let mut bytes = signed::unsigned(Kind::Object, key, signer, blobs, payload);
        bytes[12] = tag;
        let message = signed::message(&bytes);
        let alg = key_wrap::SignAlg::Ed25519;
        bytes.extend(
            key_wrap::sign(alg, pkcs8, &message, key_wrap::SigningRandom::Host, None).unwrap(),
        );
        bytes
    };
    let source = tempfile::tempdir().unwrap();
    let source = Store::cas(source.path()).unwrap();
    let object = b"\x7fELF the builder's part".to_vec();
    let other = b"\x7fELF a stranger's parts".to_vec();
    assert_eq!(object.len(), other.len());
    let native = |bytes: &[u8]| hirsel_core_ir::source::NativeObject {
        bytes: bytes.to_vec(),
        debug: None,
        coverage: None,
    };
    let key = ContentHash::of_bytes(b"a release part's key");
    let bare = crate::native_object::publish(&source, key, &native(&object)).unwrap();
    let payload = source.get(key).unwrap().unwrap();
    let blobs = [(bare.address, object.len() as u64)];
    let id = builder(&listed).id;
    let good = sign(&listed, id, Kind::Object as u8, key, &blobs, &payload);
    let unsigned = signed::unsigned(Kind::Object, key, id, &blobs, &payload);
    // Each case is a fresh remote and a fresh local store: what the remote
    // serves at the record's and the blob's paths, and whether it is a hit.
    let case = |name: &str, signer: ContentHash, record: &[u8], blob: &[u8], hit: bool| {
        let kept_record = hit || blob != object;
        let files = Files::default();
        let record_path = format!("r/{signer}/{key}");
        files.lock().unwrap().insert(record_path, record.to_vec());
        let blob_path = format!("o/{}", bare.address);
        files.lock().unwrap().insert(blob_path, blob.to_vec());
        let url = remote_fixture(files, Serve::default());
        let trusted = hirsel_core_ids::hex::encode(&builder(&listed).public);
        let config = hirsel_pkg::user_config::decode(format!(
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: {url:?}, trusted: [{trusted:?}], trusted_checkers: [], settings: Some(RemoteSettings(record_bytes: Some(4096), blob_bytes: Some(1024), work_bytes: Some(1024))))))"
        ).as_bytes()).unwrap().cache.unwrap();
        let remote = Remote::new(
            config,
            &hirsel_pkg::package_store::Transport::online(),
            Default::default(),
        )
        .unwrap()
        .unwrap();
        let local = tempfile::tempdir().unwrap();
        let store = Store::cas(local.path()).unwrap();
        let read = remote.object(&store, key).unwrap();
        let blobs = crate::store::collect::blobs(local.path()).len();
        let records = std::fs::read_dir(local.path().join("signed")).map_or(0, |d| d.count());
        assert_eq!(records, kept_record as usize, "{name}: records kept");
        match hit {
            true => {
                let (read_bare, read) = read.unwrap_or_else(|| panic!("{name}: a miss"));
                assert!(read_bare == bare && read.bytes == object, "{name}");
                assert!(
                    store
                        .signed(Kind::Object, key, &[builder(&listed)], 4096)
                        .unwrap()
                        .is_some()
                );
            }
            false => assert!(read.is_none() && blobs == 0, "{name}: used or kept"),
        }
    };
    case("signed by the listed key", id, &good, &object, true);
    case("another blob's bytes", id, &good, &other, false);
    case("no signature", id, &unsigned, &object, false);
    case(
        "a zero signature",
        id,
        &[&unsigned[..], &[0; 64]].concat(),
        &object,
        false,
    );
    let stranger = builder(&unlisted).id;
    let by_stranger = sign(
        &unlisted,
        stranger,
        Kind::Object as u8,
        key,
        &blobs,
        &payload,
    );
    case("an unlisted signer", stranger, &by_stranger, &object, false);
    let claimed = sign(&unlisted, id, Kind::Object as u8, key, &blobs, &payload);
    case(
        "an unlisted key claiming the listed id",
        id,
        &claimed,
        &object,
        false,
    );
    for tag in (0..=u8::MAX).filter(|&tag| tag != Kind::Object as u8) {
        let forbidden = sign(&listed, id, tag, key, &blobs, &payload);
        case(&format!("kind tag {tag}"), id, &forbidden, &object, false);
    }
}

#[test]
fn remote_transfer_policy_bounds_both_directions() {
    use crate::store::{
        remote::Remote,
        signed::{Builder, Kind},
    };
    use hirsel_core_net::key_wrap;

    let policy = |fields: &str| {
        let text = format!(
            r#"user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: "http://127.0.0.1", trusted: [], trusted_checkers: []{fields})))"#
        );
        let config = hirsel_pkg::user_config::decode(text.as_bytes())?
            .cache
            .unwrap();
        Remote::new(
            config,
            &hirsel_pkg::package_store::Transport::online(),
            Default::default(),
        )
    };
    assert!(
        policy("")
            .err()
            .unwrap()
            .contains("host.remote.record_bytes")
    );
    let valid = ", settings: Some(RemoteSettings(record_bytes: Some(1), blob_bytes: Some(1), work_bytes: Some(1)))";
    for key in ["record_bytes", "blob_bytes", "work_bytes"] {
        let field = format!("{key}: Some(1)");
        for bad in ["None", "Some(0)"] {
            let error = policy(&valid.replace(&field, &format!("{key}: {bad}")))
                .err()
                .unwrap();
            assert!(error.contains(&format!("host.remote.{key}")), "{error}");
        }
    }
    assert!(
        policy(&valid.replace(
            "record_bytes: Some(1)",
            "record_bytes: Some(18446744073709551615)"
        ))
        .err()
        .unwrap()
        .contains("host.remote.record_bytes")
    );
    for key in ["down_s", "missing_s", "connect_s", "read_s"] {
        for value in [0, u64::MAX] {
            let text = valid.replace(
                "RemoteSettings(",
                &format!("RemoteSettings({key}: Some({value}), "),
            );
            assert!(
                policy(&text)
                    .err()
                    .unwrap()
                    .contains(&format!("host.remote.{key}"))
            );
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let pkcs8 = key_wrap::ed25519_generate();
    let signing_key = dir.path().join("builder.pk8");
    std::fs::write(&signing_key, &pkcs8).unwrap();
    let builder = Builder::new(key_wrap::ed25519_public(&pkcs8).unwrap());
    let trusted = hirsel_core_ids::hex::encode(&builder.public);
    let source = Store::cas(&dir.path().join("source")).unwrap();
    let object = b"\x7fELF object at its byte limit";
    let native = hirsel_core_ir::source::NativeObject {
        bytes: object.to_vec(),
        debug: None,
        coverage: None,
    };
    let key = ContentHash::of_bytes(b"one bounded remote object");
    let bare = crate::native_object::publish(&source, key, &native).unwrap();
    let payload = source.get(key).unwrap().unwrap();
    let record_bytes = 193 + payload.len(); // Header, one blob row, lengths and signature.
    let blob_bytes = object.len();
    let files = Files::default();
    let url = remote_fixture(files.clone(), Serve::default());
    let remote = |record, blob, work| {
        let config = hirsel_pkg::user_config::decode(format!(
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: {url:?}, trusted: [{trusted:?}], trusted_checkers: [], signing_key: Some({signing_key:?}), settings: Some(RemoteSettings(record_bytes: Some({record}), blob_bytes: Some({blob}), work_bytes: Some({work}))))))"
        ).as_bytes()).unwrap().cache.unwrap();
        Remote::new(
            config,
            &hirsel_pkg::package_store::Transport::online(),
            Default::default(),
        )
    };
    assert!(remote(record_bytes, blob_bytes, blob_bytes - 1).is_err());

    for (record, blob) in [
        (record_bytes - 1, blob_bytes),
        (record_bytes, blob_bytes - 1),
    ] {
        let remote = remote(record, blob, blob).unwrap().unwrap();
        remote.offer(Kind::Object, &source, key);
        remote.finish_uploads();
        assert!(files.lock().unwrap().is_empty());
    }
    let exact = remote(record_bytes, blob_bytes, blob_bytes)
        .unwrap()
        .unwrap();
    exact.offer(Kind::Object, &source, key);
    exact.finish_uploads();
    let record_path = format!("r/{}/{key}", builder.id);
    let blob_path = format!("o/{}", bare.address);
    let record = files.lock().unwrap()[&record_path].clone();
    assert_eq!(record.len(), record_bytes);
    assert_eq!(files.lock().unwrap()[&blob_path], object);

    let local = Store::cas(&dir.path().join("reader")).unwrap();
    let too_big = |bytes: &[u8]| [bytes, &[0]].concat();
    files
        .lock()
        .unwrap()
        .insert(record_path.clone(), too_big(&record));
    assert!(exact.object(&local, key).unwrap().is_none());
    files.lock().unwrap().insert(record_path, record);
    files
        .lock()
        .unwrap()
        .insert(blob_path.clone(), too_big(object));
    assert!(exact.object(&local, key).unwrap().is_none());
    assert!(!local.blob_path(bare.address).exists());
    files.lock().unwrap().insert(blob_path, object.to_vec());
    assert_eq!(exact.object(&local, key).unwrap().unwrap().1.bytes, object);

    for (record, blob) in [
        (record_bytes - 1, blob_bytes),
        (record_bytes, blob_bytes - 1),
    ] {
        let remote = remote(record, blob, blob).unwrap().unwrap();
        assert!(remote.object(&local, key).unwrap().is_none());
    }
}

#[test]
fn body_resource_refusal_round_trips_and_follows_its_item() {
    use std::fmt::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut source = String::from("fn oversized() -> u64 {\n    let a0 = (1u64, 1u64)\n");
    for n in 1..=30 {
        writeln!(source, "    let a{n} = (a{p}, a{p})", p = n - 1).unwrap();
    }
    source.push_str("    1\n}\n");
    let check = |source| {
        Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request(source, dir.path()), &mut Meter::new(false))
            .unwrap()
    };
    let cold = check(&source);
    assert!(!cold.accepted());
    assert!(cold.diagnostics.is_empty() && cold.incomplete.is_empty());
    let [before] = &cold.resources[..] else {
        panic!("expected one resource refusal, got {:?}", cold.resources);
    };
    assert!(before.message.contains("131071 type nodes"));
    assert_eq!(before.primary.item, 0);

    let moved = format!("fn first() -> u64 {{ 1 }}\n{source}");
    let warm = check(&moved);
    assert!(!warm.accepted());
    assert_eq!(names(&warm), ["first"]);
    let [after] = &warm.resources[..] else {
        panic!(
            "expected one cached resource refusal, got {:?}",
            warm.resources
        );
    };
    assert_eq!(after.message, before.message);
    assert_eq!(after.primary.span, before.primary.span);
    assert_eq!(after.primary.item, 1);
}

/// A remote session whose `PUT`s the remote refuses `403` (a read-only
/// token) uploads nothing and still reads: a record already there is a hit
/// after the refusal. A name the remote lacked is not asked for again until
/// `host.remote.missing_s` passes, and is then received. Bug: a refused write
/// trips the process-wide breaker and every read of the session misses; a
/// negative cache entry that never expires, or that is evicted while fresh.
#[test]
fn remote_refused_writes_keep_reads_and_missing_names_expire() {
    use crate::store::{
        remote::Remote,
        signed::{Builder, Kind},
    };
    use hirsel_core_net::key_wrap;
    let dir = tempfile::tempdir().unwrap();
    let pkcs8 = key_wrap::ed25519_generate();
    let signing_key = dir.path().join("builder.pk8");
    std::fs::write(&signing_key, &pkcs8).unwrap();
    let builder = Builder::new(key_wrap::ed25519_public(&pkcs8).unwrap());
    let trusted = hirsel_core_ids::hex::encode(&builder.public);
    let session = |url: &str| {
        let config = hirsel_pkg::user_config::decode(format!(
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: {url:?}, trusted: [{trusted:?}], trusted_checkers: [], signing_key: Some({signing_key:?}), settings: Some(RemoteSettings(missing_s: Some(1), record_bytes: Some(4096), blob_bytes: Some(1024), work_bytes: Some(1024))))))"
        ).as_bytes()).unwrap().cache.unwrap();
        let transport = hirsel_pkg::package_store::Transport::online();
        Remote::new(config, &transport, Default::default())
            .unwrap()
            .unwrap()
    };
    let source = Store::cas(&dir.path().join("source")).unwrap();
    let object = |name: &str| format!("\x7fELF {name}").into_bytes();
    let publish = |name: &str| {
        let key = ContentHash::of_bytes(name.as_bytes());
        let native = hirsel_core_ir::source::NativeObject {
            bytes: object(name),
            debug: None,
            coverage: None,
        };
        let bare = crate::native_object::publish(&source, key, &native).unwrap();
        (
            key,
            [
                format!("r/{}/{key}", builder.id),
                format!("o/{}", bare.address),
            ],
        )
    };
    let (held, _) = publish("held");
    let (refused, refused_paths) = publish("refused");
    let (late, late_paths) = publish("late");
    let published = Files::default();
    let writer = session(&remote_fixture(published.clone(), Serve::default()));
    writer.offer(Kind::Object, &source, held);
    writer.offer(Kind::Object, &source, late);
    writer.finish_uploads();
    let files = Files::new(std::sync::Mutex::new(published.lock().unwrap().clone()));
    let late_files = late_paths.map(|path| {
        let bytes = files.lock().unwrap().remove(&path).unwrap();
        (path, bytes)
    });
    let read_only = Serve {
        put: "403 Forbidden",
        ..Serve::default()
    };
    let remote = session(&remote_fixture(files.clone(), read_only));
    remote.offer(Kind::Object, &source, refused);
    remote.finish_uploads();
    for path in &refused_paths {
        assert!(!files.lock().unwrap().contains_key(path), "{path} uploaded");
    }
    let local = Store::cas(&dir.path().join("reader")).unwrap();
    let read = |key| remote.object(&local, key).unwrap().map(|(_, o)| o.bytes);
    assert_eq!(
        read(held),
        Some(object("held")),
        "a read after a refused write"
    );
    assert_eq!(read(late), None);
    files.lock().unwrap().extend(late_files);
    assert_eq!(read(late), None, "a missing name asked for again at once");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(
        read(late),
        Some(object("late")),
        "a missing name never expires"
    );
}

/// Three listed builders, of which only the last signed a record naming 48
/// blobs of distinct bytes and lengths, behind a remote that answers each
/// request after 40 ms. With one request in flight and with sixteen, the
/// record is a hit and every blob in `o/` is the bytes served under its own
/// name. Bug: a pooled read that publishes one response under another
/// request's name, or keeps a short or foreign body. The wall time of both
/// arms is the cold-miss measurement; sixteen in flight must take under a
/// quarter of one in flight, which waits ≥ 51 round trips.
#[test]
fn remote_request_pool_keeps_every_blob_under_its_own_name() {
    use crate::store::{
        remote::Remote,
        signed::{self, Builder, Kind},
    };
    use hirsel_core_net::key_wrap;
    use sha2::Digest;
    let keys: Vec<Vec<u8>> = (0..3).map(|_| key_wrap::ed25519_generate()).collect();
    let builders: Vec<Builder> = (keys.iter())
        .map(|pkcs8| Builder::new(key_wrap::ed25519_public(pkcs8).unwrap()))
        .collect();
    let trusted = (builders.iter())
        .map(|b| format!("{:?}", hirsel_core_ids::hex::encode(&b.public)))
        .collect::<Vec<_>>()
        .join(", ");
    let bodies: Vec<Vec<u8>> = (0..48)
        .map(|i| format!("blob {i};").repeat(i + 1).into_bytes())
        .collect();
    let blobs: Vec<(ContentHash, u64)> = (bodies.iter())
        .map(|body| {
            (
                ContentHash(sha2::Sha256::digest(body).into()),
                body.len() as u64,
            )
        })
        .collect();
    let key = ContentHash::of_bytes(b"a record naming many blobs");
    let signer = builders[2].id;
    let mut record = signed::unsigned(Kind::Object, key, signer, &blobs, b"payload");
    let message = signed::message(&record);
    record.extend(
        key_wrap::sign(
            key_wrap::SignAlg::Ed25519,
            &keys[2],
            &message,
            key_wrap::SigningRandom::Host,
            None,
        )
        .unwrap(),
    );
    let mut served: std::collections::HashMap<String, Vec<u8>> = (blobs.iter())
        .zip(&bodies)
        .map(|((address, _), body)| (format!("o/{address}"), body.clone()))
        .collect();
    served.insert(format!("r/{signer}/{key}"), record);
    let latency = Serve {
        latency: std::time::Duration::from_millis(40),
        ..Serve::default()
    };
    let mut wall = Vec::new();
    for requests in [1, 16] {
        let url = remote_fixture(Files::new(std::sync::Mutex::new(served.clone())), latency);
        let config = hirsel_pkg::user_config::decode(format!(
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: {url:?}, trusted: [{trusted}], trusted_checkers: [], settings: Some(RemoteSettings(requests: Some({requests}), record_bytes: Some(1048576), blob_bytes: Some(1048576), work_bytes: Some(1048576))))))"
        ).as_bytes()).unwrap().cache.unwrap();
        let transport = hirsel_pkg::package_store::Transport::online();
        let remote = Remote::new(config, &transport, Default::default())
            .unwrap()
            .unwrap();
        let local = tempfile::tempdir().unwrap();
        let store = Store::cas(local.path()).unwrap();
        let start = std::time::Instant::now();
        let signed = remote.signed(&store, Kind::Object, key).unwrap();
        wall.push(start.elapsed());
        assert_eq!(signed.unwrap().signer, signer, "{requests} in flight");
        for (address, body) in blobs.iter().map(|b| b.0).zip(&bodies) {
            let kept = std::fs::read(store.blob_path(address)).unwrap();
            assert_eq!(&kept, body, "{requests} in flight: o/{address}");
        }
    }
    eprintln!(
        "cold miss at 40 ms: 1 in flight {:?}, 16 in flight {:?}",
        wall[0], wall[1]
    );
    assert!(wall[1] * 4 < wall[0], "{wall:?}");
}
