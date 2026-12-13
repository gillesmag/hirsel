use super::*;

/// Each blob of a content store against its plain bytes under the checksum
/// its referrer holds: every flipped byte, every power-loss shape (short,
/// zero-filled, missing) and another blob's whole bytes at its name read as
/// nothing; the whole blob reads back. An executable's link slot (`slots`)
/// is checked the same way: its image damaged, or swapped for its own debug
/// file's bytes, is a miss, so the build links again rather than run it. Bug:
/// a read that skips the blob or slot check. Records and selections are pack
/// entries, refused by their pack's Mac and row checks (`store::hpack`).
#[test]
fn damaged_disk_bytes_are_a_miss() {
    use sha2::Digest;
    use twox_hash::XxHash3_64;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::cas(dir.path()).unwrap();
    let payload = b"published payload";
    let key = store.put(payload).unwrap();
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
    slots::keep(Some(&store), link_key, &mut linked).unwrap();
    let blob = crate::store::kind::BLOB;
    let slot = slots::root(dir.path())
        .join(link_key.to_string())
        .join("image");
    let file = |bytes: &[u8]| std::fs::write(&slot, bytes).unwrap();
    // Per kind: its whole bytes and another's; a write the read's own check
    // must refuse (a blob's under its old row check, which the pack refuses),
    // a write of another's bytes that passes every check but the reader's,
    // a removal and a restoring write; and whether it reads.
    type Write<'a> = &'a dyn Fn(&[u8]);
    let kinds: [(
        &str,
        &[u8],
        &[u8],
        [Write; 2],
        &dyn Fn(),
        Write,
        &dyn Fn() -> bool,
    ); 2] = [
        (
            "blob",
            object,
            other,
            [
                &|b| assert!(store.damage(blob, bare.address, |e| *e = b.to_vec())),
                &|b| assert!(store.forge(blob, bare.address, |e| *e = b.to_vec())),
            ],
            &|| store.forget(blob, bare.address),
            &|b| store.write_blob(bare, b).unwrap(),
            &|| store.get_blob(bare).unwrap().is_some(),
        ),
        (
            "executable",
            image,
            debug,
            [&file, &file],
            &|| std::fs::remove_file(&slot).unwrap(),
            &file,
            // Any image at all is a hit: a damaged one that loads would be
            // run. The whole read's bytes are checked below.
            &|| slots::load(dir.path(), link_key).unwrap().is_some(),
        ),
    ];
    for (kind, good, swapped, [write, forge], remove, restore, reads) in kinds {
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
        forge(swapped);
        assert!(!reads(), "{kind}: another's bytes");
        remove();
        assert!(!reads(), "{kind}: missing");
        restore(good);
        assert!(reads(), "{kind}: whole");
    }
    assert_eq!(store.get(key).unwrap().unwrap(), payload);
    assert_eq!(&*store.get_blob(bare).unwrap().unwrap(), object);
    let loaded = slots::load(dir.path(), link_key).unwrap().unwrap();
    assert!(*loaded.bytes == *image && loaded.debug == debug);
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
    let store = Store::cas(&dir.path().join("store")).unwrap();
    let key = |n: u8| ContentHash::of_bytes(&[b'k', n]);
    let mtime = |n: u8| {
        std::fs::metadata(slots::root(store.root()).join(key(n).to_string()))
            .unwrap()
            .modified()
            .unwrap()
    };
    // Each use is repeated until its slot is strictly the newest: the
    // filesystem clock is coarse.
    let mut newest = None;
    for n in 0..12u8 {
        let mut image = NativeImage::new(vec![0x7f, n].into(), vec![n], 0);
        slots::keep(Some(&store), key(n), &mut image).unwrap();
        while newest.is_some_and(|m| mtime(n) <= mtime(m)) {
            slots::keep(Some(&store), key(n), &mut image).unwrap();
        }
        newest = Some(n);
        if n == 7 {
            assert!(slots::load(store.root(), key(0)).unwrap().is_some());
            while mtime(0) <= mtime(7) {
                assert!(slots::load(store.root(), key(0)).unwrap().is_some());
            }
            newest = Some(0);
        }
    }
    let kept: Vec<u8> = (0..12)
        .filter(|&n| {
            slots::load(store.root(), key(n))
                .unwrap()
                .is_some_and(|image| *image.bytes == [0x7f, n] && image.debug == [n])
        })
        .collect();
    assert_eq!(kept, [0, 5, 6, 7, 8, 9, 10, 11]);
}

/// A loopback depot over HTTP, serving the paths in `files`. A path's tag is
/// the quoted SHA-256 of its bytes.
/// - `GET`: a `Range` is answered 206 with exactly those bytes, and an
///   `If-None-Match` naming the path's tag is answered 304.
/// - `PUT`: stores, answering `serve.put`, unless `serve.put` refuses it, or
///   its `If-None-Match: *` or `If-Match` does not hold (412).
/// One request per connection, each answered on its own thread after
/// `serve.latency`. Returns its base URL and the count of requests answered.
type Files = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>;
#[derive(Clone, Copy)]
struct Serve {
    latency: std::time::Duration,
    /// The status line a `PUT` gets; only `200 OK` stores the body.
    put: &'static str,
    conditional_catalog_only: bool,
    read_bearer: Option<&'static str>,
    write_bearer: Option<&'static str>,
}
impl Default for Serve {
    fn default() -> Self {
        Self {
            latency: std::time::Duration::ZERO,
            put: "200 OK",
            conditional_catalog_only: false,
            read_bearer: None,
            write_bearer: None,
        }
    }
}
type Requests = std::sync::Arc<std::sync::atomic::AtomicUsize>;
fn remote_fixture(files: Files, serve: Serve) -> (String, Requests) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Requests::default();
    let counted = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (files, counted) = (files.clone(), counted.clone());
            std::thread::spawn(move || answer(stream.unwrap(), &files, serve, &counted));
        }
    });
    fn tag(bytes: &[u8]) -> String {
        use sha2::Digest;
        format!("\"{}\"", ContentHash(sha2::Sha256::digest(bytes).into()))
    }
    fn answer(stream: std::net::TcpStream, files: &Files, serve: Serve, counted: &Requests) {
        let mut reader = BufReader::new(stream);
        let mut authorization = None;
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut words = line.split_whitespace();
        let (method, path) = (words.next().unwrap().to_owned(), words.next().unwrap());
        let path = path.trim_start_matches('/').to_owned();
        let (mut length, mut range, mut none_match, mut matches) = (0, None, None, None);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header.trim().is_empty() {
                break;
            }
            let Some((name, value)) = header.split_once(':') else {
                continue;
            };
            let value = value.trim().to_owned();
            match name.to_ascii_lowercase().as_str() {
                "authorization" => authorization = Some(value),
                "content-length" => length = value.parse().unwrap(),
                "range" => {
                    let (start, end) = value
                        .strip_prefix("bytes=")
                        .unwrap()
                        .split_once('-')
                        .unwrap();
                    range = Some((
                        start.parse::<usize>().unwrap(),
                        end.parse::<usize>().unwrap(),
                    ));
                }
                "if-none-match" => none_match = Some(value),
                "if-match" => matches = Some(value),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        std::thread::sleep(serve.latency);
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut files = files.lock().unwrap();
        let mut etag = None;
        let (status, body) = match (method.as_str(), files.get(&path)) {
            ("PUT", _) if authorization.as_deref() != serve.write_bearer => {
                ("403 Forbidden", Vec::new())
            }
            ("GET", _) if authorization.as_deref() != serve.read_bearer => {
                ("401 Unauthorized", Vec::new())
            }
            ("PUT", _) if serve.put != "200 OK" => (serve.put, Vec::new()),
            ("PUT", current) => {
                let holds = match (&none_match, &matches) {
                    (Some(star), _) if star == "*" => current.is_none(),
                    (_, Some(wanted)) => current.is_some_and(|bytes| tag(bytes) == *wanted),
                    _ => true,
                };
                match holds {
                    true => {
                        files.insert(path, body);
                        ("200 OK", Vec::new())
                    }
                    false => ("412 Precondition Failed", Vec::new()),
                }
            }
            ("GET", Some(bytes)) => match range {
                Some((start, end)) if start <= end && end < bytes.len() => {
                    ("206 Partial Content", bytes[start..=end].to_vec())
                }
                Some(_) => ("416 Range Not Satisfiable", Vec::new()),
                None if none_match.as_deref() == Some(tag(bytes).as_str()) => {
                    ("304 Not Modified", Vec::new())
                }
                None if serve.conditional_catalog_only && path.starts_with("m/c/") => {
                    ("403 Forbidden", Vec::new())
                }
                None => {
                    etag = Some(tag(bytes));
                    ("200 OK", bytes.clone())
                }
            },
            _ => ("404 Not Found", Vec::new()),
        };
        drop(files);
        let mut stream = reader.into_inner();
        let etag = etag.map_or_else(String::new, |tag| format!("etag: {tag}\r\n"));
        let head = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\n{etag}connection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(&body).unwrap();
    }
    (url, requests)
}

/// A builder key written under `dir`: its PKCS#8 bytes, its path and its
/// builder.
fn builder_key(dir: &Path, name: &str) -> (Vec<u8>, PathBuf, crate::remote::Builder) {
    use hirsel_core_net::key_wrap;
    let pkcs8 = key_wrap::ed25519_generate();
    let path = dir.join(format!("{name}.pk8"));
    std::fs::write(&path, &pkcs8).unwrap();
    let builder = crate::remote::Builder::new(key_wrap::ed25519_public(&pkcs8).unwrap());
    (pkcs8, path, builder)
}

/// A remote session over `url` trusting `trusted`, signing with `signer`,
/// under the `RemoteSettings` fields `settings`, keeping its depot's
/// catalogs and indexes in the content store at `cache`.
fn remote_session(
    url: &str,
    trusted: &[&crate::remote::Builder],
    signer: Option<&Path>,
    settings: &str,
    cache: &Path,
) -> Result<Option<crate::remote::Remote>, String> {
    let trusted = (trusted.iter())
        .map(|b| format!("{:?}", hirsel_core_ids::hex::encode(&b.public)))
        .collect::<Vec<_>>()
        .join(", ");
    let signer = signer.map_or_else(|| "None".into(), |p| format!("Some({p:?})"));
    let config = hirsel_config_schema::user_config::decode(format!(
        "user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, trusted: [{trusted}], trusted_checkers: [], trusted_testers: [], verdict_epochs: [], signing_key: {signer}, settings: Some(RemoteSettings({settings})))))"
    ).as_bytes())?
    .cache
    .unwrap();
    let transport = hirsel_pkg::package_store::Transport::online();
    let compiler = hirsel_compiler_id::IDENTITY;
    crate::remote::Remote::new(config, &transport, Default::default(), compiler, cache)
}

fn native(bytes: &[u8]) -> hirsel_core_ir::source::NativeObject {
    hirsel_core_ir::source::NativeObject {
        bytes: bytes.to_vec(),
        debug: None,
        coverage: None,
    }
}

/// A depot's packs and catalogs against their signatures (`store::hpack`'s
/// signed form). A listed builder's object, published by its own session or
/// signed by hand, is a hit whose bytes are the builder's. It is a miss that
/// keeps neither blob nor record when:
/// - a byte of its blob or its record differs from what the pack's signed
///   SHA-256 names;
/// - a byte of the pack's index differs, its check recomputed so only the
///   signature can catch it;
/// - the pack is another key's signature over the same entries, or the
///   catalog is another key's;
/// - the listed key signed a pack that also holds a selection, or a blob
///   under another blob's name.
///
/// Bug: a read that uses received bytes before checking their hash, or uses
/// a pack or catalog before checking its signer, or admits a kind that does
/// not travel.
#[test]
fn remote_bytes_and_records_are_used_only_when_they_check() {
    use crate::remote::Kind;
    use crate::store::{hpack, kind};
    use hirsel_core_net::key_wrap;
    use sha2::Digest;
    use std::collections::HashMap;
    let dir = tempfile::tempdir().unwrap();
    let (listed_key, listed_path, listed) = builder_key(dir.path(), "listed");
    let (_, unlisted_path, _) = builder_key(dir.path(), "unlisted");
    let source = Store::cas(&dir.path().join("source")).unwrap();
    let object = b"\x7fELF the builder's part".to_vec();
    let other = b"\x7fELF a stranger's parts".to_vec();
    assert_eq!(object.len(), other.len());
    let key = ContentHash::of_bytes(b"a release part's key");
    let bare = crate::native_object::publish(&source, key, &native(&object)).unwrap();
    let payload = source.get(key).unwrap().unwrap().to_vec();
    let settings = "record_bytes: Some(4096), blob_bytes: Some(4096), work_bytes: Some(65536)";
    // The depot `signer`'s own session writes for `key`.
    let depot = |signer: &Path| {
        let files = Files::default();
        let (url, _) = remote_fixture(files.clone(), Serve::default());
        let cache = dir.path().join("writer-cache");
        let writer = remote_session(&url, &[], Some(signer), settings, &cache);
        let writer = writer.unwrap().unwrap();
        writer.offer(Kind::Object, &source, key);
        writer.finish_uploads();
        files.lock().unwrap().clone()
    };
    let mine = depot(&listed_path);
    let theirs = depot(&unlisted_path);
    let path = |files: &HashMap<String, Vec<u8>>, prefix: &str| {
        files
            .keys()
            .find(|path| path.starts_with(prefix))
            .unwrap()
            .clone()
    };
    let (pack, catalog) = (path(&mine, "m/p/"), path(&mine, "m/c/"));
    let (their_pack, their_catalog) = (path(&theirs, "m/p/"), path(&theirs, "m/c/"));
    // Each case is a fresh remote serving `files`, a fresh session and a
    // fresh local store.
    let case = |name: &str, files: HashMap<String, Vec<u8>>, hit: bool| {
        let (url, _) = remote_fixture(Files::new(std::sync::Mutex::new(files)), Serve::default());
        let scratch = tempfile::tempdir().unwrap();
        let cache = scratch.path().join("cache");
        let remote = remote_session(&url, &[&listed], None, settings, &cache);
        let remote = remote.unwrap().unwrap();
        let store = Store::cas(&scratch.path().join("store")).unwrap();
        let read = remote.object(&store, key).unwrap();
        let kept_blob = store.has_blob(bare.address).unwrap();
        let kept_record = store.clone().origin(listed.id).get(key).unwrap();
        match hit {
            true => {
                let (read_bare, read) = read.unwrap_or_else(|| panic!("{name}: a miss"));
                assert!(read_bare == bare && read.bytes == object, "{name}");
                assert_eq!(kept_record.as_deref(), Some(&payload[..]), "{name}");
            }
            false => assert!(
                read.is_none() && !kept_blob && kept_record.is_none(),
                "{name}: used or kept"
            ),
        }
    };
    case("the listed builder's own depot", mine.clone(), true);
    let flipped = |at: usize| {
        let mut files = mine.clone();
        files.get_mut(&pack).unwrap()[at] ^= 1;
        files
    };
    let bytes = &mine[&pack];
    let find = |needle: &[u8]| {
        bytes
            .windows(needle.len())
            .position(|w| w == needle)
            .unwrap()
    };
    case("a byte of the blob", flipped(find(&object)), false);
    case(
        "a byte of the record",
        flipped(find(&payload) + payload.len() / 2),
        false,
    );
    let mut resealed = mine.clone();
    let tampered = resealed.get_mut(&pack).unwrap();
    // The first row's xxh3: no reader checks it against a payload it lacks.
    tampered[hpack::index_start(bytes).unwrap() as usize + 56] ^= 1;
    hpack::tests::reseal_keeping_mac(tampered);
    case("a byte of the index, its check recomputed", resealed, false);
    let mut swapped = mine.clone();
    // The same entries make the same pack but for its signature.
    assert_eq!(theirs[&their_pack].len(), bytes.len());
    swapped.insert(pack.clone(), theirs[&their_pack].clone());
    case(
        "another key's pack under the listed catalog",
        swapped,
        false,
    );
    let mut foreign = theirs.clone();
    foreign.insert(catalog.clone(), theirs[&their_catalog].clone());
    case("another key's catalog at the listed path", foreign, false);

    let sign = |message: &[u8]| -> std::io::Result<Vec<u8>> {
        let alg = key_wrap::SignAlg::Ed25519;
        let random = key_wrap::SigningRandom::Host;
        Ok(key_wrap::sign(alg, &listed_key, message, random, None).unwrap())
    };
    let cosign = [hpack::Cosign {
        key: hpack::Verifier::Ed25519(&listed.public),
        sign: &sign,
    }];
    let entry = |kind, name: ContentHash, bytes: &[u8]| hpack::Put {
        kind,
        name: name.0,
        origin: hpack::LOCAL,
        revision: None,
        bytes: bytes.to_vec(),
    };
    // A depot of one pack of `entries` and a catalog listing it, both signed
    // by the listed key.
    let by_hand = |entries: Vec<hpack::Put<Vec<u8>>>| {
        let mut pack = Vec::new();
        let len = hpack::write_sealed(&mut pack, hpack::Seal::Signed(&cosign), entries).unwrap();
        let index_at = hpack::index_start(&pack).unwrap();
        let name = ContentHash(sha2::Sha256::digest(&pack).into());
        let listing = [len.to_le_bytes(), index_at.to_le_bytes()].concat();
        let mut listed_catalog = Vec::new();
        let row = vec![entry(kind::DEPOT, name, &listing)];
        hpack::write_sealed(&mut listed_catalog, hpack::Seal::Signed(&cosign), row).unwrap();
        HashMap::from([
            (format!("m/p/{name}"), pack),
            (catalog.clone(), listed_catalog),
        ])
    };
    let blob = || entry(kind::BLOB, bare.address, &object);
    let record = || entry(kind::RECORD, key, &payload);
    case(
        "the same entries signed by hand",
        by_hand(vec![blob(), record()]),
        true,
    );
    let selection = entry(
        kind::SELECTION,
        ContentHash::of_bytes(b"a name"),
        b"selected",
    );
    case(
        "a selection beside them",
        by_hand(vec![blob(), record(), selection]),
        false,
    );
    let misnamed = entry(kind::BLOB, bare.address, &other);
    case(
        "another blob's bytes under its name",
        by_hand(vec![misnamed, record()]),
        false,
    );
}

/// `host.remote` bounds. Each is refused when it is zero, absent, or a value
/// its field cannot hold. Each holds at its exact edge in both directions:
/// - A session whose record or blob bound is one byte under the object's
///   uploads nothing.
/// - A session whose record, blob or lookup bound is one byte under reads
///   nothing and keeps no blob.
/// - At the exact bounds the object travels and reads back as the builder's
///   bytes.
///
/// Bug: an off-by-one bound, or a bound checked on one side only.
#[test]
fn remote_transfer_policy_bounds_both_directions() {
    use crate::remote::Kind;
    let dir = tempfile::tempdir().unwrap();
    let policy = |fields: &str| {
        remote_session(
            "http://127.0.0.1",
            &[],
            None,
            fields,
            &dir.path().join("cache"),
        )
    };
    let valid = "record_bytes: Some(1), blob_bytes: Some(1), work_bytes: Some(1)";
    for key in ["record_bytes", "blob_bytes", "work_bytes"] {
        let field = format!("{key}: Some(1)");
        for bad in ["None", "Some(0)"] {
            let error = policy(&valid.replace(&field, &format!("{key}: {bad}")))
                .err()
                .unwrap();
            assert!(error.contains(&format!("host.remote.{key}")), "{error}");
        }
    }
    let huge = valid.replace(
        "record_bytes: Some(1)",
        "record_bytes: Some(18446744073709551615)",
    );
    assert!(
        policy(&huge)
            .err()
            .unwrap()
            .contains("host.remote.record_bytes")
    );
    for key in ["down_s", "connect_s", "read_s"] {
        for value in [0, u64::MAX] {
            let error = policy(&format!("{key}: Some({value}), {valid}"))
                .err()
                .unwrap();
            assert!(error.contains(&format!("host.remote.{key}")), "{error}");
        }
    }

    let (_, signing_key, builder) = builder_key(dir.path(), "builder");
    let source = Store::cas(&dir.path().join("source")).unwrap();
    // An object larger than a pack's index, so the lookup bound, not the
    // index, is what one byte less refuses.
    let object: Vec<u8> = (0..65536u32).map(|i| (i * 7 % 251) as u8).collect();
    let key = ContentHash::of_bytes(b"one bounded remote object");
    let bare = crate::native_object::publish(&source, key, &native(&object)).unwrap();
    let record = source.get(key).unwrap().unwrap().len() as u64;
    let blob = object.len() as u64;
    let work = record + blob;
    let settings = |record: u64, blob: u64, work: u64| {
        format!("record_bytes: Some({record}), blob_bytes: Some({blob}), work_bytes: Some({work})")
    };
    assert!(policy(&settings(record, blob, blob - 1)).is_err());
    let files = Files::default();
    let (url, _) = remote_fixture(files.clone(), Serve::default());
    let cache = dir.path().join("writer-cache");
    for (record, blob) in [(record - 1, blob), (record, blob - 1)] {
        let fields = settings(record, blob, work);
        let writer = remote_session(&url, &[], Some(&signing_key), &fields, &cache);
        let writer = writer.unwrap().unwrap();
        writer.offer(Kind::Object, &source, key);
        writer.finish_uploads();
        assert!(files.lock().unwrap().is_empty(), "{fields}: uploaded");
    }
    let fields = settings(record, blob, work);
    let writer = remote_session(&url, &[], Some(&signing_key), &fields, &cache);
    let writer = writer.unwrap().unwrap();
    writer.offer(Kind::Object, &source, key);
    writer.finish_uploads();

    let read = |record, blob, work| {
        let scratch = tempfile::tempdir().unwrap();
        let fields = settings(record, blob, work);
        let reader = remote_session(&url, &[&builder], None, &fields, &scratch.path().join("c"));
        let local = Store::cas(&scratch.path().join("store")).unwrap();
        let read = reader.unwrap().unwrap().object(&local, key).unwrap();
        (
            read.map(|(_, object)| object.bytes),
            local.has_blob(bare.address).unwrap(),
        )
    };
    for (record, blob, work) in [
        (record - 1, blob, work),
        (record, blob - 1, work),
        (record, blob, work - 1),
    ] {
        let fields = settings(record, blob, work);
        assert_eq!(read(record, blob, work), (None, false), "{fields}: read");
    }
    assert_eq!(read(record, blob, work), (Some(object), true));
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
    let b = before.budget.clone().unwrap().measured;
    assert_eq!((b.amount, b.limit), (131071, hirsel_core_front::TYPE_NODES));
    assert_eq!(before.primary.item, 0);

    let moved = format!("fn first() -> u64 {{ 1 }}\n{source}");
    let warm = check(&moved);
    assert!(!warm.accepted());
    assert_eq!(names(&warm), ["first"]);
    let [after] = &warm.resources[..] else {
        panic!("expected one cached refusal, got {:?}", warm.resources);
    };
    assert_eq!(after.message, before.message);
    assert_eq!(after.budget, before.budget);
    assert_eq!(after.primary.span, before.primary.span);
    assert_eq!(after.primary.item, 1);
}

/// A session whose `PUT`s the remote refuses with 403 (a read-only token)
/// uploads nothing and still reads: a record already there is a hit after
/// the refusal. Once its depot is open, a name that no listed builder's pack
/// holds is a miss that asks the remote nothing. A later session that kept
/// the depot's catalog and index asks for the catalog alone, by its tag.
/// Bug: a refused write trips the process-wide breaker and every read of the
/// session misses; a miss probes the remote; or every session fetches an
/// index again.
#[test]
fn remote_refused_writes_keep_reads_and_a_miss_asks_nothing() {
    use crate::remote::{Kind, Remote};
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let (_, signing_key, builder) = builder_key(dir.path(), "builder");
    let settings = "record_bytes: Some(4096), blob_bytes: Some(1024), work_bytes: Some(65536)";
    let session = |url: &str, cache: &str| {
        let cache = dir.path().join(cache);
        let remote = remote_session(url, &[&builder], Some(&signing_key), settings, &cache);
        remote.unwrap().unwrap()
    };
    let source = Store::cas(&dir.path().join("source")).unwrap();
    let object = |name: &str| format!("\x7fELF {name}").into_bytes();
    let publish = |name: &str| {
        let key = ContentHash::of_bytes(name.as_bytes());
        crate::native_object::publish(&source, key, &native(&object(name))).unwrap();
        key
    };
    let (held, refused) = (publish("held"), publish("refused"));
    let missing = ContentHash::of_bytes(b"never published");
    let published = Files::default();
    let (url, _) = remote_fixture(published.clone(), Serve::default());
    let writer = session(&url, "writer-cache");
    writer.offer(Kind::Object, &source, held);
    writer.finish_uploads();
    let before = published.lock().unwrap().clone();
    let files = Files::new(std::sync::Mutex::new(before.clone()));
    let read_only = Serve {
        put: "403 Forbidden",
        ..Serve::default()
    };
    let (url, requests) = remote_fixture(files.clone(), read_only);
    let remote = session(&url, "reader-cache");
    remote.offer(Kind::Object, &source, refused);
    remote.finish_uploads();
    assert!(*files.lock().unwrap() == before, "a refused session wrote");
    let local = Store::cas(&dir.path().join("reader")).unwrap();
    let read = |remote: &Remote, key| remote.object(&local, key).unwrap().map(|(_, o)| o.bytes);
    assert_eq!(
        read(&remote, held),
        Some(object("held")),
        "a read after a refused write"
    );
    let asked = requests.load(Ordering::SeqCst);
    assert_eq!(read(&remote, missing), None);
    assert_eq!(
        requests.load(Ordering::SeqCst),
        asked,
        "a miss asked the remote"
    );
    let warm = session(&url, "reader-cache");
    assert_eq!(read(&warm, missing), None);
    assert_eq!(
        requests.load(Ordering::SeqCst),
        asked + 1,
        "a warm session asked for more than its one catalog"
    );
}

/// Every GET, including ranged reads, uses only the read credential.
#[test]
fn remote_bearer_credentials_are_scoped_to_the_method() {
    use crate::remote::{Kind, Remote};
    const CASE: &str = "tests::disk_frames::remote_bearer_credentials_are_scoped_to_the_method";
    if std::env::var_os("HIRSEL_DEPOT_AUTH_TEST_CHILD").is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE, "--nocapture"])
            .env("HIRSEL_DEPOT_AUTH_TEST_CHILD", "1")
            .env("HIRSEL_DEPOT_TEST_READ", "read.fixture")
            .output()
            .unwrap();
        let output = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            ["read.fixture", "write.fixture", "private.fixture"]
                .iter()
                .all(|secret| !output.contains(secret)),
            "a credential appeared in diagnostics"
        );
        assert!(
            result.status.success() && output.contains("1 passed"),
            "{output}"
        );
        return;
    }
    let read = "Some(Bearer(Environment(\"HIRSEL_DEPOT_TEST_READ\")))";
    let temp = tempfile::tempdir().unwrap();
    let (_, signer, builder) = builder_key(temp.path(), "builder");
    let public = hirsel_core_ids::hex::encode(&builder.public);
    let token_file = temp.path().join("credential");
    std::fs::write(&token_file, b"write.fixture\n").unwrap();
    let config = |url: &str, read: &str, write: &str, cache: &str| {
        let doc = format!(
            "user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, trusted: [{public:?}], trusted_checkers: [], trusted_testers: [], verdict_epochs: [], signing_key: Some({signer:?}), read_auth: {read}, write_auth: {write}, settings: Some(RemoteSettings(record_bytes: Some(4096), blob_bytes: Some(4096), work_bytes: Some(65536))))))"
        );
        let config = hirsel_config_schema::user_config::decode(doc.as_bytes())?
            .cache
            .unwrap();
        Remote::new(
            config,
            &hirsel_pkg::package_store::Transport::online(),
            Default::default(),
            hirsel_compiler_id::IDENTITY,
            &temp.path().join(cache),
        )
    };
    let source = Store::cas(&temp.path().join("source")).unwrap();
    let held = ContentHash::of_bytes(b"held");
    let other = ContentHash::of_bytes(b"other");
    for key in [held, other] {
        crate::native_object::publish(&source, key, &native(&key.0)).unwrap();
    }
    let file = format!("Some(Bearer(File({token_file:?})))");
    for (mode, read_config, wanted) in [
        ("public", "None", None),
        ("private", read, Some("Bearer read.fixture")),
    ] {
        let serve = Serve {
            read_bearer: wanted,
            write_bearer: Some("Bearer write.fixture"),
            ..Default::default()
        };
        let (url, _) = remote_fixture(Files::default(), serve);
        let remote = config(&url, read_config, &file, &format!("{mode}-writer"))
            .unwrap()
            .unwrap();
        remote.offer(Kind::Object, &source, held);
        remote.finish_uploads();
        let receiver = Store::cas(&temp.path().join(mode)).unwrap();
        assert_eq!(
            remote.object(&receiver, held).unwrap().unwrap().1.bytes,
            held.0
        );
        let denied = config(&url, read_config, "None", &format!("{mode}-denied"))
            .unwrap()
            .unwrap();
        denied.offer(Kind::Object, &source, other);
        denied.finish_uploads();
        let cold = Store::cas(&temp.path().join(format!("{mode}-cold"))).unwrap();
        assert_eq!(denied.object(&cold, held).unwrap().unwrap().1.bytes, held.0);
        assert!(denied.object(&cold, other).unwrap().is_none());
        if wanted.is_some() {
            let refused = config(&url, "None", &file, "wrong-read").unwrap().unwrap();
            assert!(
                refused
                    .object(&Store::cas(&temp.path().join("cold-401")).unwrap(), held)
                    .unwrap()
                    .is_none()
            );
        }
    }
    std::fs::write(&token_file, b"private.fixture invalid").unwrap();
    let invalid = config("https://cache.example", read, &file, "invalid")
        .err()
        .unwrap();
    assert!(!invalid.contains("private.fixture"));
    std::fs::remove_file(&token_file).unwrap();
    assert!(config("https://cache.example", read, &file, "missing").is_err());
    let error = config("http://cache.example", read, &file, "plain")
        .err()
        .unwrap();
    assert!(!error.contains("read.fixture") && !error.contains("write.fixture"));
}
/// A server's 200 and ETag authenticate neither its listing nor a base for publication.
#[test]
fn remote_corrupt_catalog_preserves_verified_copy_and_refuses_publication() {
    use crate::remote::Kind;
    let dir = tempfile::tempdir().unwrap();
    let (_, signing_key, builder) = builder_key(dir.path(), "builder");
    let files = Files::default();
    let (url, _) = remote_fixture(files.clone(), Serve::default());
    let cache = dir.path().join("catalog-cache");
    let new_session = || {
        remote_session(
            &url,
            &[&builder],
            Some(&signing_key),
            "record_bytes: Some(4096), blob_bytes: Some(4096), work_bytes: Some(65536)",
            &cache,
        )
        .unwrap()
        .unwrap()
    };
    let source = Store::cas(&dir.path().join("source")).unwrap();
    let publish = |bytes: &[u8]| {
        let key = ContentHash::of_bytes(bytes);
        crate::native_object::publish(&source, key, &native(bytes)).unwrap();
        key
    };
    let held = publish(b"\x7fELF held");
    let new = publish(b"\x7fELF new");
    let seed = new_session();
    seed.offer(Kind::Object, &source, held);
    seed.finish_uploads();
    let source_name = files
        .lock()
        .unwrap()
        .keys()
        .find(|p| p.starts_with("m/c/"))
        .unwrap()
        .clone();
    let reader = Store::cas(&dir.path().join("reader")).unwrap();
    assert_eq!(
        new_session()
            .object(&reader, held)
            .unwrap()
            .unwrap()
            .1
            .bytes,
        b"\x7fELF held"
    );
    let original = files.lock().unwrap()[&source_name].clone();
    let verifier = [crate::store::hpack::Verifier::Ed25519(&builder.public)];
    let pack = crate::store::hpack::Pack::signed(original.clone(), &verifier).unwrap();
    let signature = crate::store::hpack::tests::authenticators(&original)[0].start;
    let mut failures = Vec::new();
    for (arm, damage) in [
        ("entry", pack.row(0).offset as usize),
        ("signature", signature),
    ] {
        let mut invalid = original.clone();
        invalid[damage] ^= 1;
        files
            .lock()
            .unwrap()
            .insert(source_name.clone(), invalid.clone());
        let altered = new_session();
        altered.offer(Kind::Object, &source, new);
        altered.finish_uploads();
        // Revalidate the old ETag from a server that supplies no catalog body.
        // A fresh object store can restore only with the verified catalog kept earlier.
        let snapshots = Files::new(std::sync::Mutex::new(files.lock().unwrap().clone()));
        snapshots
            .lock()
            .unwrap()
            .insert(source_name.clone(), original.clone());
        let (snapshot, _) = remote_fixture(
            snapshots,
            Serve {
                conditional_catalog_only: true,
                ..Default::default()
            },
        );
        let reader = remote_session(
            &snapshot,
            &[&builder],
            None,
            "record_bytes: Some(4096), blob_bytes: Some(4096), work_bytes: Some(65536)",
            &cache,
        )
        .unwrap()
        .unwrap();
        let cold = Store::cas(&dir.path().join(arm)).unwrap();
        let cached_intact = reader
            .object(&cold, held)
            .unwrap()
            .is_some_and(|(_, o)| o.bytes == b"\x7fELF held");
        let refused = files.lock().unwrap()[&source_name] == invalid;
        if !cached_intact || !refused {
            failures.push(format!(
                "{arm}: kept verified copy={cached_intact}, refused replacement={refused}"
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Three listed builders, of which only the last holds a record naming 48
/// blobs of distinct bytes and lengths, written as several packs, behind a
/// remote that answers each request after 5 ms. With one request in flight
/// and with sixteen, the record is a hit and every blob kept is the bytes
/// served under its own name. Bug: a pooled read that keeps one response
/// under another request's name, or a short or foreign body.
#[test]
fn remote_request_pool_keeps_every_blob_under_its_own_name() {
    use crate::remote::Kind;
    let dir = tempfile::tempdir().unwrap();
    let keys: Vec<_> = (0..3)
        .map(|i| builder_key(dir.path(), &format!("builder-{i}")))
        .collect();
    let builders: Vec<_> = keys.iter().map(|(_, _, builder)| builder).collect();
    let source = Store::cas(&dir.path().join("source")).unwrap();
    let bodies: Vec<Vec<u8>> = (0..48)
        .map(|i| format!("blob {i};").repeat(i + 1).into_bytes())
        .collect();
    let definitions = (bodies[1..].iter().enumerate())
        .map(|(i, body)| {
            let name = ContentHash::of_bytes(format!("definition {i}").as_bytes());
            (name, source.put_blob(body).unwrap())
        })
        .collect();
    let key = ContentHash::of_bytes(b"a record naming many blobs");
    crate::native_object::publish_with(&source, key, &native(&bodies[0]), definitions).unwrap();
    let files = Files::default();
    let (url, _) = remote_fixture(files.clone(), Serve::default());
    let packs = "record_bytes: Some(1048576), blob_bytes: Some(2048), work_bytes: Some(1048576)";
    let cache = dir.path().join("writer-cache");
    let writer = remote_session(&url, &[], Some(&keys[2].1), packs, &cache);
    let writer = writer.unwrap().unwrap();
    writer.offer(Kind::Object, &source, key);
    writer.finish_uploads();
    let served = files.lock().unwrap().clone();
    // A precondition: the blobs span several packs, so reads fan over them.
    let packs = served.keys().filter(|path| path.starts_with("m/p/"));
    assert!(packs.count() > 2);
    let latency = Serve {
        latency: std::time::Duration::from_millis(5),
        ..Serve::default()
    };
    for requests in [1, 16] {
        let files = Files::new(std::sync::Mutex::new(served.clone()));
        let (url, _) = remote_fixture(files, latency);
        let settings = format!(
            "requests: Some({requests}), record_bytes: Some(1048576), blob_bytes: Some(1048576), work_bytes: Some(1048576)"
        );
        let scratch = tempfile::tempdir().unwrap();
        let reader = remote_session(&url, &builders, None, &settings, &scratch.path().join("c"));
        let store = Store::cas(&scratch.path().join("store")).unwrap();
        let read = reader.unwrap().unwrap().object(&store, key).unwrap();
        let read = read.unwrap_or_else(|| panic!("{requests} in flight: a miss"));
        assert_eq!(read.1.bytes, bodies[0], "{requests} in flight");
        for body in &bodies {
            let bare = crate::store::Bare::of(body);
            let kept = store.get_blob(bare).unwrap();
            assert_eq!(
                kept.as_deref(),
                Some(&body[..]),
                "{requests} in flight: {}",
                bare.address
            );
        }
    }
}

#[path = "disk_frames/remote_trust.rs"]
mod remote_trust;
