use super::*;
use crate::{PathPolicy, statements};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use hirsel_config_schema::{
    Config, Limits,
    product_v1::{HostInventoryV1, HostOs, PayloadEntry},
};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Mutex},
};
use ureq::{
    Agent, Body, SendBody,
    http::{Request as HttpRequest, Response},
    middleware::MiddlewareNext,
};

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const BASE: &str = "https://mirror.example/bytes";

type Files = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Default)]
struct Web {
    files: Arc<Mutex<Files>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Web {
    fn attach(&self, source: &ReleaseSource) {
        let web = self.clone();
        source.set_test_agent(
            Agent::config_builder()
                .middleware(
                    move |request: HttpRequest<SendBody>, _: MiddlewareNext<'_>| {
                        let url = request.uri().to_string();
                        assert!(!request.headers().contains_key("authorization"));
                        web.requests.lock().unwrap().push(url.clone());
                        let files = web.files.lock().unwrap();
                        let (status, data) = match files.get(&url) {
                            Some(bytes) => (200, bytes.clone()),
                            None => (404, Vec::new()),
                        };
                        Ok(Response::builder()
                            .status(status)
                            .body(Body::builder().data(data))?)
                    },
                )
                .build()
                .new_agent(),
        );
    }

    fn put(&self, url: String, data: &[u8]) {
        self.files.lock().unwrap().insert(url, data.to_vec());
    }

    fn asset_requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.requests.lock().unwrap())
            .into_iter()
            .filter(|url| !url.starts_with("https://hirsel.ai/releases/v2/"))
            .collect()
    }
}

struct TestRelease {
    tag: Tag,
    record: Digest,
    archive: Vec<u8>,
    image: Vec<u8>,
}

impl TestRelease {
    fn names(&self) -> [String; 2] {
        [format!("hirsel-launcher-{HOST}"), self.tag.asset(HOST)]
    }

    fn assets(&self) -> impl Iterator<Item = (String, &[u8])> {
        self.names()
            .into_iter()
            .zip([self.image.as_slice(), &self.archive])
    }
}

struct Published {
    web: Web,
    bytes: ReleaseSource,
    root: [u8; 32],
    grants: Vec<u8>,
    signer: Ed25519KeyPair,
}

impl Published {
    fn new() -> Self {
        let web = Web::default();
        let bytes = ReleaseSource::published();
        web.attach(&bytes);
        let root = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let signer = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
        let payload = json!({"schema": 2, "sequence": 1, "keys": [{
            "role": "record", "scope": "*", "public_key": STANDARD.encode(signer.public_key()),
        }]});
        let grants = statements::authorize(&root, &serde_json::to_vec(&payload).unwrap()).unwrap();
        web.put("https://hirsel.ai/releases/v2/keys.json".into(), &grants);
        Self {
            web,
            bytes,
            root: root.public_key().as_ref().try_into().unwrap(),
            grants,
            signer,
        }
    }

    fn release(&self, version: &str) -> TestRelease {
        let tag: Tag = version.parse().unwrap();
        let archive = archive(version);
        let image = format!("fixture launcher for {version}").into_bytes();
        let payload = serde_json::to_vec(&json!({
            "schema": 3, "tag": tag.canonical(), "class": "stable", "commit": COMMIT,
            "published_at": 1700000000, "sums_sha256": Digest::of(b"fixture sums"),
            "hosts": [{
                "host": HOST, "name": tag.asset(HOST), "size": archive.len(),
                "sha256": Digest::of(&archive), "targets": [HOST],
                "assets": [{
                    "role": "launcher", "name": format!("hirsel-launcher-{HOST}"), "host": HOST,
                    "sha256": Digest::of(&image),
                }],
            }],
        }))
        .unwrap();
        let trust = statements::Trust::update(&self.root, &self.grants, 0).unwrap();
        let signed = statements::sign_record(&trust, &self.signer, &payload, &tag).unwrap();
        let record = Digest::of(&payload);
        let encoded_tag = tag.canonical().replace('+', "%2B");
        for path in [format!("tags/{encoded_tag}"), format!("records/{record}")] {
            self.web.put(
                format!("https://hirsel.ai/releases/v2/{path}.json"),
                &signed,
            );
        }
        TestRelease {
            tag,
            record,
            archive,
            image,
        }
    }

    fn authority(&self) -> Authority<'_> {
        Authority {
            root: &self.root,
            grants: &self.grants,
            ..Authority::production(&self.bytes)
        }
    }
}

fn archive(version: &str) -> Vec<u8> {
    let contract = HostInventoryV1::read(
        include_bytes!("../tree/host-inventory-v1.hcfg"),
        Limits::default(),
    )
    .unwrap();
    let host = contract
        .hosts
        .iter()
        .find(|(host, _)| host == HOST)
        .unwrap();
    let (floor, llvm) = match &host.1 {
        HostOs::Linux(floor) => (
            json!({
                "glibc": floor.glibc, "interpreter": floor.interpreter,
                "shared_libraries": floor.shared_libraries,
            }),
            "lib/libLLVM.so.1",
        ),
        HostOs::Darwin => (serde_json::Value::Null, "lib/libLLVM.1.dylib"),
    };
    let runtime = "runtime/hirsel.a";
    let helper = "runtime/hirsel-exec-helper";
    let link = "link/host.json";
    let kit = format!("link/kit/{HOST}/stub");
    let mut payload = contract.payload;
    payload.assembly.extend([
        PayloadEntry::Executable(helper.into()),
        PayloadEntry::Data(runtime.into()),
        PayloadEntry::Data(link.into()),
        PayloadEntry::Data(kit),
        PayloadEntry::Data(llvm.into()),
    ]);
    let compiler = format!(
        r#"#!/bin/sh
case "$1" in
    --version) printf 'hirsel {version}\n' ;;
    env) printf '{{"version":"{version}","target":"{HOST}","installed_root":"%s","products":{{"core":{{"registered":true}},"std":{{"registered":true}}}}}}\n' "${{0%/*}}" ;;
    *) exit 2 ;;
esac
"#,
    );
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut append = |name: &str, data: &[u8], mode| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, name, data).unwrap();
    };
    let mut roles = BTreeMap::new();
    let mut files = BTreeMap::new();
    for (role, entries) in [
        ("assembly", payload.assembly),
        ("certificates", payload.certificates),
        ("fleet", payload.fleet),
        ("ingress", payload.ingress),
        ("platform", payload.platform),
        ("serving-pack", vec![payload.serving_pack]),
        ("storage", payload.storage),
    ] {
        let mut paths = Vec::new();
        for entry in entries {
            let (path, mode) = match entry {
                PayloadEntry::Data(path) => (path, 0o644),
                PayloadEntry::Executable(path) => (path, 0o755),
            };
            files
                .entry(path.clone())
                .and_modify(|current| *current |= mode)
                .or_insert(mode);
            paths.push(path);
        }
        paths.sort();
        roles.insert(role, paths);
    }
    files.remove("hirsel");
    files.remove("hirsel-core-toolchain.json");
    for (path, mode) in files {
        append(&path, path.as_bytes(), mode);
    }
    append("hirsel", compiler.as_bytes(), 0o755);
    for (name, data) in [
        (
            "hirsel-host.json",
            json!({"version": 1, "target": HOST, "linux_floor": floor, "roles": roles}),
        ),
        (
            "hirsel-build.json",
            json!({"commit": COMMIT, "hirsel_sha256": Digest::of(compiler.as_bytes())}),
        ),
        (
            "hirsel-core-toolchain.json",
            json!({
                "version": 1, "runtimes": [{"path": runtime, "target": HOST}],
                "links": {HOST: link}, "exec_helpers": {HOST: helper},
            }),
        ),
    ] {
        append(name, &serde_json::to_vec(&data).unwrap(), 0o644);
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn install(home: &Path, release: &TestRelease, authority: &Authority<'_>) {
    bootstrap(
        &Bootstrap {
            prefix: home,
            channel: &crate::Channel::Exact(release.tag.clone()),
            path: PathPolicy::NoModify,
            mode: Extent::Apply,
            check_path: false,
        },
        authority,
    )
    .unwrap();
}

fn upgrade_to(
    home: &Path,
    release: &TestRelease,
    flags: &[&str],
    authority: &Authority<'_>,
) -> Result<i32> {
    let args = ["upgrade", "--version"]
        .into_iter()
        .map(Into::into)
        .chain([release.tag.canonical().into()])
        .chain(flags.iter().copied().map(Into::into))
        .collect();
    let invocation = Invocation::parse(home, args, None)?;
    upgrade::run(
        home,
        &home.join("bin/hirsel"),
        &invocation,
        authority,
        upgrade::contract(&invocation.arguments),
    )
}

#[test]
fn asset_mirror_https_upgrade_fails_closed() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().canonicalize().unwrap().join("home");
    let published = Published::new();
    let old = published.release("9.0.0");
    let next = published.release("9.1.0+build.1");
    for release in [&old, &next] {
        let tag = release.tag.canonical().replace('+', "%2B");
        for (name, data) in release.assets() {
            let name = name.replace('+', "%2B");
            published.web.put(
                format!("https://github.com/hirsel-lang/hirsel/releases/download/{tag}/{name}"),
                data,
            );
        }
    }
    install(&home, &old, &published.authority());
    assert_eq!(published.web.asset_requests().len(), 2);
    let mirror = ReleaseSource::mirror(BASE.as_ref(), DOWNLOAD_BASE).unwrap();
    published.web.attach(&mirror);
    let authority = published.authority().with_assets(&mirror);
    let active = home.join(".install/default.json");
    let before = fs::read(&active).unwrap();
    let image = format!("{BASE}/v9.1.0%2Bbuild.1/hirsel-launcher-{HOST}");
    let archive = format!("{BASE}/v9.1.0%2Bbuild.1/hirsel-v9.1.0%2Bbuild.1-{HOST}.tar.gz");
    for (flags, code) in [(&["--check"][..], 1), (&["--dry-run"][..], 0)] {
        assert_eq!(upgrade_to(&home, &next, flags, &authority).unwrap(), code);
        assert_eq!(fs::read(&active).unwrap(), before);
        assert!(published.web.asset_requests().is_empty());
    }
    let missing = upgrade_to(&home, &next, &[], &authority).unwrap_err();
    assert_eq!(missing.code, Code::ReleaseMissing);
    assert!(
        missing
            .detail
            .contains("release mirror is missing hirsel-launcher-")
    );
    assert_eq!(published.web.asset_requests(), [image.clone()]);
    assert_eq!(fs::read(&active).unwrap(), before);

    published.web.put(image.clone(), &next.image);
    let missing = upgrade_to(&home, &next, &[], &authority).unwrap_err();
    assert_eq!(missing.code, Code::ReleaseMissing);
    assert!(
        missing
            .detail
            .contains("release mirror is missing hirsel-v")
    );
    assert_eq!(
        published.web.asset_requests(),
        [image.clone(), archive.clone()]
    );
    assert_eq!(fs::read(&active).unwrap(), before);

    published
        .web
        .put(archive.clone(), &vec![0; next.archive.len()]);
    let corrupt = upgrade_to(&home, &next, &[], &authority).unwrap_err();
    assert_eq!(corrupt.code, Code::IntegrityFailure);
    assert!(corrupt.detail.contains("checksum mismatch"));
    assert_eq!(
        published.web.asset_requests(),
        [image.clone(), archive.clone()]
    );
    assert_eq!(fs::read(&active).unwrap(), before);
    assert_eq!(fs::read(home.join("bin/hirsel")).unwrap(), old.image);

    published.web.put(archive.clone(), &next.archive);
    assert_eq!(upgrade_to(&home, &next, &[], &authority).unwrap(), 0);
    assert_eq!(published.web.asset_requests(), [image, archive]);
    assert_eq!(
        default_release(state(&home).unwrap().as_ref())
            .unwrap()
            .unwrap()
            .record,
        next.record
    );
    assert_eq!(upgrade_to(&home, &old, &[], &authority).unwrap(), 0);
    assert_eq!(upgrade_to(&home, &next, &[], &authority).unwrap(), 0);
    assert!(published.web.asset_requests().is_empty());
}

#[test]
fn asset_mirror_flat_file_worker_and_offline() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let mirror = root.join("flat mirror");
    fs::create_dir(&mirror).unwrap();
    let base = format!("file://{}", mirror.display());
    let published = Published::new();
    let release = published.release("9.0.1");
    let home = root.join("home");
    let [image, archive] = release.names();
    fs::write(mirror.join(&archive), &release.archive).unwrap();
    let real_image = root.join("real-image");
    fs::write(&real_image, &release.image).unwrap();
    let run_worker = || {
        crate::worker::run(
            [
                OsStr::new("install"),
                OsStr::new("--prefix"),
                home.as_os_str(),
                OsStr::new("--version"),
                OsStr::new("9.0.1"),
                OsStr::new("--no-modify-path"),
                OsStr::new("--asset-base"),
                base.as_ref(),
            ]
            .into_iter()
            .map(Into::into)
            .collect(),
            &published.authority(),
        )
    };
    std::os::unix::fs::symlink(&real_image, mirror.join(&image)).unwrap();
    assert_eq!(run_worker().unwrap_err().code, Code::Filesystem);
    fs::remove_file(mirror.join(&image)).unwrap();
    let fifo = mirror.join(&image);
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(run_worker().unwrap_err().code, Code::IntegrityFailure);
    fs::remove_file(fifo).unwrap();
    assert!(!home.join("bin/hirsel").exists());
    fs::write(mirror.join(&image), &release.image).unwrap();
    assert_eq!(run_worker().unwrap(), 0);
    assert_eq!(fs::read(home.join("bin/hirsel")).unwrap(), release.image);
    assert!(published.web.asset_requests().is_empty());

    let source = ReleaseSource::mirror(base.as_ref(), DOWNLOAD_BASE).unwrap();
    let authority = published.authority().with_assets(&source);
    let uncached = published.release("9.0.2");
    for (name, data) in uncached.assets() {
        fs::write(mirror.join(name), data).unwrap();
    }
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let manifest = format!(
        r#"pkg_v1.Package(toolchain: Some(ToolchainPin(request: "9.0.2", release: "9.0.2", record_sha256: "{}")))"#,
        uncached.record,
    );
    fs::write(project.join("hirsel.hcfg"), &manifest).unwrap();
    let command = |arguments: &[&str], offline| {
        let invocation = Invocation::parse(
            &project,
            arguments.iter().copied().map(Into::into).collect(),
            offline,
        )
        .unwrap();
        dispatch(&home, &home.join("bin/hirsel"), &invocation, &authority)
    };
    command(
        &[
            "toolchain",
            "setup",
            "resolve",
            "--checkout-root",
            project.to_str().unwrap(),
        ],
        None,
    )
    .unwrap();
    let record = uncached.record.to_string();
    let install = ["toolchain", "setup", "install", "--record", &record];
    let refused = command(&install, Some(OsStr::new("1"))).unwrap_err();
    assert_eq!(refused.code, Code::ReleaseMissing);
    let generation = home
        .join("toolchains/v9.0.2")
        .join(HOST)
        .join(Digest::of(&uncached.archive).to_string());
    assert!(!generation.exists());
    command(&install, None).unwrap();
    assert!(generation.join("hirsel").is_file());
    assert_eq!(
        fs::read_to_string(project.join("hirsel.hcfg")).unwrap(),
        manifest
    );
    fs::rename(mirror, root.join("unavailable")).unwrap();
    command(&install, Some(OsStr::new("1"))).unwrap();
    command(&install, None).unwrap();
    assert!(published.web.asset_requests().is_empty());
}

#[test]
fn asset_mirror_refuses_ambiguous_bases() {
    for base in [
        "",
        "http://example.test",
        "https://user@example.test",
        "https://example.test:bad",
        "https://example.test/path?q",
        "https://example.test/path#fragment",
        "https://example.test/../a",
        "https://example.test//a",
        "https://example.test/a%2Fb",
        "https://example.test/%2e%2e/a",
        "https://example.test/a%5cb",
        "file://elsewhere/var/releases",
        "file://relative",
        "file:////releases",
        "file:///var/../releases",
        "file:///var/releases?query",
        "file:///var/releases#fragment",
        "file:///var/a%2fb",
        "file:///var/a\\b",
    ] {
        let Err(error) = ReleaseSource::mirror(base.as_ref(), DOWNLOAD_BASE) else {
            panic!("accepted {base:?}");
        };
        assert_eq!(error.code, Code::InvalidInput, "{base}");
        assert_eq!(error.field, Some(DOWNLOAD_BASE), "{base}");
    }
}
