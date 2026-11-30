//! Row-one selection contract. No test starts a compiler or needs a public release.
use super::*;
use crate::Code;
use std::{
    cell::Cell,
    ffi::OsStr,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

const HOST: &str = "x86_64-unknown-linux-gnu";
const COMMIT: &str = "5460775a01234567890123456789012345678901";
/// Each read must address the expected object. An unconfigured source panics
/// if a frozen run or an exact pin tries to contact it.
struct Fixture<'a> {
    expected: Option<Lookup<'a>>,
    result: Option<Vec<u8>>,
}

impl Catalog for Fixture<'_> {
    fn open(&self, lookup: Lookup<'_>) -> Result<Option<Box<dyn std::io::Read + '_>>> {
        assert_eq!(Some(&lookup), self.expected.as_ref());
        Ok(self
            .result
            .as_deref()
            .map(|bytes| Box::new(bytes) as Box<dyn std::io::Read>))
    }
}

#[derive(Default)]
struct History(Cell<Option<Checkpoint>>);
impl Decisions for History {
    fn tag_for_record(&self, _: Digest) -> Result<Option<Tag>> {
        Ok(None)
    }
    fn checkpoint(&self, _: &str) -> Result<Option<Checkpoint>> {
        Ok(self.0.get())
    }
    fn advance(
        &self,
        name: &str,
        previous: Option<Checkpoint>,
        new: Checkpoint,
        _: &[u8],
        _: &Release,
    ) -> Result<()> {
        assert_eq!(name, "stable");
        assert_eq!(self.0.replace(Some(new)), previous);
        Ok(())
    }
}

fn manifest(pin: &str) -> String {
    format!(
        "pkg_v1.Package(future: SecretSauce(99), nested: Package(toolchain: Broken), toolchain: {pin})"
    )
}

fn pin(request: &str, release: &str, digest: Digest) -> String {
    format!(
        r#"Some(ToolchainPin(request: "{request}", release: "{release}", record_sha256: "{digest}"))"#
    )
}

fn args(dir: &Path, argv: &[&str]) -> Invocation {
    Invocation::parse(dir, argv.iter().copied().map(Into::into).collect(), None).unwrap()
}

#[derive(serde::Deserialize)]
struct Discovery {
    bug: String,
    cwd: String,
    argv: Vec<String>,
    env: Option<String>,
    override_at: Option<String>,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    offline: bool,
    winner: String,
}

#[test]
fn toolchain_selection_contract() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let app = root.join("nested");
    fs::create_dir(&app).unwrap();
    fs::write(root.join(".git"), "gitdir: /outside").unwrap();
    let project = app.join("hirsel.hcfg");
    let old = "1.0.0-rc.2";
    use crate::statements::{Trust, sign_record};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ring::signature::Ed25519KeyPair;
    use sha2::{Digest as _, Sha256};
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../statements/fixtures/corpus.json")).unwrap();
    let input = |name: &str| corpus["inputs"][name].as_str().unwrap().as_bytes();
    let public = STANDARD
        .decode(corpus["root"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let trust = Trust::update(&public, input("keys1"), 0).unwrap();
    let mut payload = corpus["expected_record"].clone();
    let old_tag: Tag = old.parse().unwrap();
    payload["tag"] = old_tag.canonical().into();
    payload["class"] = "pre".into();
    payload["hosts"][0]["name"] = old_tag.asset(HOST).into();
    let payload = serde_json::to_vec(&payload).unwrap();
    let digest = Digest::of(&payload);
    let signer =
        Ed25519KeyPair::from_seed_unchecked(&Sha256::digest(b"Hirsel v2 public fixture record"))
            .unwrap();
    let signed_old = sign_record(&trust, &signer, &payload, &old_tag).unwrap();
    let default = corpus["digest"].as_str().unwrap().parse().unwrap(); // v2.3.4
    let private = Request::Published("stable".parse().unwrap());
    fs::write(&project, manifest(&pin(old, old, digest))).unwrap();
    let older = Request::Pinned(Pin {
        request: Selector::Exact(old_tag.clone()),
        release: old_tag.clone(),
        record: digest,
    });
    let rows: Vec<Discovery> = serde_json::from_str(include_str!("discovery.json")).unwrap();
    for row in rows {
        let overrides = row.override_at.map(|relative| {
            let path = root.join(relative).canonicalize().unwrap();
            let meta = fs::metadata(&path).unwrap();
            Override {
                directory: path,
                device: meta.dev(),
                inode: meta.ino() ^ u64::from(row.stale),
                request: private.clone(),
            }
        });
        let invocation = Invocation::parse(
            &root.join(&row.cwd),
            row.argv.iter().map(Into::into).collect(),
            None,
        )
        .unwrap();
        assert_eq!(invocation.offline, row.offline, "{}", row.bug);
        let result = discover(
            &invocation,
            row.env.as_deref().map(OsStr::new),
            overrides.as_slice(),
            Some(default),
        )
        .unwrap();
        let (source, request) = match row.winner.as_str() {
            "project" => (Source::Project(project.clone()), older.clone()),
            "override" => (Source::Override(app.clone()), private.clone()),
            "environment" => (Source::Environment, private.clone()),
            "argument" => (
                Source::Argument,
                Request::Published("2.1.0".parse().unwrap()),
            ),
            "default" => (Source::Default, Request::Record(default)),
            other => panic!("unknown fixture outcome {other}"),
        };
        assert_eq!(
            (result.source, result.request),
            (source, request),
            "{}",
            row.bug
        );
        let forwarded = if row.winner == "argument" {
            &row.argv[3..]
        } else {
            &row.argv[..]
        };
        assert_eq!(
            invocation.arguments,
            forwarded
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
            "{}",
            row.bug
        );
    }
    let launch = args(&app, &["run"]);
    let winner = discover(&launch, None, &[], Some(default)).unwrap();
    assert!(
        Invocation::parse(&app, vec!["run".into()], Some(OsStr::new("1")))
            .unwrap()
            .offline
    );
    let never = Fixture {
        expected: None,
        result: None,
    };
    let archive: Digest = "9df2a47bee5f48b9752b2cbd2d6075076556ee293adc97f66f0e0a916e4f6471"
        .parse()
        .unwrap();
    let cache = Fixture {
        expected: Some(Lookup::Record(digest)),
        result: Some(signed_old),
    };
    let history = History::default();
    let first = "1.0.0-pre.1".parse().unwrap();
    let resolver = Resolver {
        home: &root,
        host: HOST,
        launcher: &root.join("launcher"),
        first_inline_release: &first,
        cached: &cache,
        now: 150,
        trust: &trust,
        decisions: &history,
        remote: &never,
    };
    let Resolution::Release(Release {
        tag,
        root: generation,
        ..
    }) = resolver.resolve(&winner, true, &[]).unwrap()
    else {
        panic!("expected release")
    };
    assert_eq!(tag, old_tag);
    assert_eq!(
        generation,
        root.join("toolchains/v1.0.0-rc.2")
            .join(HOST)
            .join(archive.to_string())
    );
    assert_eq!(
        resolver
            .resolve(&winner, false, &["made-up-target".into()])
            .unwrap_err()
            .code,
        Code::InvalidInput
    );
    let missing = Fixture {
        expected: cache.expected.clone(),
        result: None,
    };
    let frozen = Resolver {
        cached: &missing,
        ..resolver
    };
    assert_eq!(
        frozen.resolve(&winner, true, &[]).unwrap_err().code,
        Code::ReleaseMissing
    );
    assert_eq!(
        Resolver {
            host: "unqualified-host",
            ..resolver
        }
        .resolve(&winner, false, &[])
        .unwrap_err()
        .code,
        Code::UnsupportedHost
    );
    let pre_field = "1.1.0".parse().unwrap();
    let refusal = Resolver {
        first_inline_release: &pre_field,
        cached: &never,
        ..resolver
    }
    .resolve(&winner, false, &[])
    .unwrap_err();
    assert_eq!(refusal.code, Code::UnsupportedInlineToolchain);
    assert!(refusal.detail.contains("v1.0.0-rc.2") && refusal.detail.contains("v1.1.0"));

    let stable_digest: Digest = corpus["digest"].as_str().unwrap().parse().unwrap();
    let stable_record = Fixture {
        expected: Some(Lookup::Record(stable_digest)),
        result: Some(input("release").to_vec()),
    };
    let stable_pointer = Fixture {
        expected: Some(Lookup::Pointer("stable")),
        result: Some(input("pointer").to_vec()),
    };
    let Resolution::Release(Release {
        tag,
        record,
        archive: selected_archive,
        ..
    }) = Resolver {
        cached: &stable_record,
        remote: &stable_pointer,
        ..resolver
    }
    .bootstrap(&crate::Channel::Default, false, &[])
    .unwrap()
    else {
        panic!("expected stable release")
    };
    assert_eq!(
        (tag.canonical(), record, selected_archive),
        ("v2.3.4".into(), stable_digest, archive)
    );
    // Reopen the actual release through the effective project pin. The
    // verification lane's oracle defines the authorization and outcome of
    // each lookup, including rotation and revocation while offline.
    let oracle: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../statements/fixtures/oracle.json")).unwrap();
    for name in [
        "frozen exact payload",
        "rotation overlap new, same digest",
        "revoked old",
        "wrong digest",
    ] {
        let case = oracle.iter().find(|case| case["name"] == name).unwrap();
        let trust =
            Trust::update(&public, input(case["trust"].as_str().unwrap_or("keys1")), 0).unwrap();
        let record = case["pin"]
            .as_str()
            .map(|s| s.parse().unwrap())
            .unwrap_or(stable_digest);
        let cache = Fixture {
            expected: Some(Lookup::Record(record)),
            result: Some(input(case["input"].as_str().unwrap()).to_vec()),
        };
        let tag: Tag = corpus["expected_record"]["tag"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let project_pin = Winner {
            source: Source::Project(project.clone()),
            request: Request::Pinned(Pin {
                request: Selector::Exact(tag.clone()),
                release: tag,
                record,
            }),
        };
        let answer = Resolver {
            cached: &cache,
            trust: &trust,
            ..resolver
        }
        .resolve(&project_pin, true, &[]);
        let expected = case["expect"].as_str().unwrap();
        if expected == "ok" {
            let Resolution::Release(Release {
                record,
                archive: selected,
                ..
            }) = answer.unwrap()
            else {
                panic!("expected {name} to resolve")
            };
            assert_eq!((record, selected), (stable_digest, archive), "{name}");
        } else {
            let failure = answer.unwrap_err();
            assert_eq!(failure.code, Code::IntegrityFailure, "{name}");
            assert!(failure.detail.contains(expected), "{name}: {failure}");
        }
    }
    // Equal precedence never permits an exact pin to execute a different build.
    for (spec, returned, accepted) in [
        ("v1.0.0+2", "1.0.0+10", false),
        ("v1.0.0+2", "1.0.0+2", true),
        ("stable", "1.0.0-rc.2", false),
        ("stable", "1.0.0", true),
        ("1.0", "1.1.0", false),
        ("1.0", "1.0.9", true),
        ("pre", "1.0.0", false),
        ("pre", "1.0.0-rc.2", true),
    ] {
        assert_eq!(
            spec.parse::<Selector>()
                .unwrap()
                .matches(&returned.parse().unwrap(), COMMIT),
            accepted,
            "{spec} resolves {returned}"
        );
    }
    for bad in [
        "nightly",
        "nightly-2026-11-30",
        "commit:5460775a",
        "01.0",
        "1.*",
        "/bin/tool",
    ] {
        assert!(bad.parse::<Selector>().is_err(), "{bad}");
    }
    for bad in [
        "Broken".to_string(),
        pin("pre", "2.0.0", digest),
        pin(old, old, digest).replace(&digest.to_string(), "00"),
        format!("{}, toolchain: None", pin(old, old, digest)),
    ] {
        fs::write(&project, manifest(&bad)).unwrap();
        let err = discover(&launch, None, &[], Some(default)).unwrap_err();
        assert_eq!(err.code, Code::InvalidInput);
        assert!(err.detail.contains(project.to_str().unwrap()));
    }
    fs::write(
        root.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["nested"])"#,
    )
    .unwrap();
    fs::write(&project, manifest(&pin(old, old, digest))).unwrap();
    let conflict = discover(&launch, None, &[], None).unwrap_err();
    assert!(conflict.detail.contains("owning workspace"));
    fs::remove_file(&project).unwrap();
    fs::write(root.join("hirsel.hcfg"), manifest(&pin(old, old, digest))).unwrap();
    fs::create_dir(app.join(".git")).unwrap();
    assert_eq!(
        discover(&launch, None, &[], Some(default)).unwrap().source,
        Source::Default
    );

    let fleet = Selector::Commit(COMMIT.into());
    let commit_name = format!("commit:{COMMIT}");
    let absent = Fixture {
        expected: Some(Lookup::Pointer(&commit_name)),
        result: None,
    };
    let ask = Winner {
        source: Source::Argument,
        request: Request::Published(fleet.clone()),
    };
    assert_eq!(
        Resolver {
            cached: &absent,
            remote: &absent,
            ..resolver
        }
        .resolve(&ask, false, &[])
        .unwrap_err()
        .code,
        Code::ReleaseMissing
    );
    fs::write(resolver.launcher, b"launcher").unwrap();
    let driver = app.join("hirsel");
    fs::write(&driver, b"local compiler").unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(app.join("std")).unwrap();
    fs::write(
        app.join("hirsel-core-toolchain.json"),
        r#"{"version":11,"products":{"std":"std"}}"#,
    )
    .unwrap();
    fs::write(
        app.join("hirsel-build.json"),
        serde_json::json!({"commit":COMMIT,"hirsel_sha256":Digest::of(b"local compiler")})
            .to_string(),
    )
    .unwrap();
    for (path, commit, expected_root) in [
        (&app, Some(COMMIT), Some(app.clone())),
        (&driver, None, None),
    ] {
        let request = Request::Local {
            path: path.clone(),
            expect_commit: commit.map(str::to_owned),
        };
        let Resolution::Local(local) = resolver
            .resolve(
                &Winner {
                    request,
                    source: Source::Environment,
                },
                true,
                &[],
            )
            .unwrap()
        else {
            panic!("expected local compiler")
        };
        assert_eq!(
            (local.executable, local.product, local.commit),
            (driver.clone(), expected_root, commit.map(str::to_owned))
        );
    }
    assert!(
        LocalCompiler::inspect(
            &app,
            resolver.launcher,
            Some("0000000000000000000000000000000000000000")
        )
        .is_err()
    );
    assert!(LocalCompiler::inspect(&driver, resolver.launcher, Some(COMMIT)).is_err());
    assert!(LocalCompiler::inspect(&driver, &driver, None).is_err());
}
