#[test]
fn local_standalone_opener_can_write_only_its_assigned_place() {
    let report = tempfile::NamedTempFile::new().unwrap();
    let credential = tempfile::NamedTempFile::new().unwrap();
    let script = format!(
        "python3 - '{}' '{}' <<'PY'\n{}\nPY",
        report.path().display(),
        credential.path().display(),
        r#"import json, os, struct, subprocess, sys
with os.fdopen(3, 'rb') as pipe:
    raw = pipe.read()
assert raw[0] == 1
at, fields = 1, {}
while at < len(raw):
    label, policy = struct.unpack_from('<QH', raw, at)
    at += 10 + policy
    length, = struct.unpack_from('<I', raw, at)
    at += 4
    fields[label] = raw[at:at+length]
    at += length
base = 3 << 32
cred = json.loads(fields[base + 9])
url = fields[base].decode() + '/' + fields[base+2].decode() + '/'
config = 'user = "' + cred['AccessKeyId'] + ':' + cred['SecretAccessKey'] + '"\n'
with open(sys.argv[2], 'w') as private:
    private.write(config)
def put(key):
    return subprocess.check_output(['curl','-sS','--aws-sigv4','aws:amz:us-east-1:s3',
        '-K','-','-X','PUT','--data-binary','probe','-o','/dev/null','-w','%{http_code}',url+key],
        input=config.encode()).decode()
with open(sys.argv[1], 'w') as obs:
    obs.write(' '.join(put(key) for key in ['place/7/item','place/8/item','code/objects/body/item']))"#
    );
    let mut rig = rig(&[&script]);
    rig.bind();
    let profile = crate::fleet_dev::LocalFleetProfile::default();
    let bin = std::env::var_os(crate::fleet_dev::LOCAL_BUCKET_BIN_ENV)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").map(|install| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join(install)
                    .join("libexec/hirsel/local_bucket")
            })
        })
        .expect("local_bucket test installation");
    let (bucket, worker) =
        super::loopback::Bucket::start_with(&rig.launcher.poll, rig.dir.path(), &profile, &bin)
            .unwrap();
    let seat = Seat {
        prefix: "place/7/".into(),
        ..bucket.root().clone()
    };
    rig.launcher.supervisor.bucket = Some(worker);
    let Request::Start(mut start) = launch(0, Mode::Serving(1, serve(0, None))) else {
        unreachable!()
    };
    let own_object = format!("{}/{}/place/7/item", seat.endpoint, seat.bucket);
    start.seat = Some((seat, "acme".into()));
    start.place = Some((7, 1));
    rig.ask(Request::Start(start.clone()));
    rig.until(|events| ended(events, &serving(1)));
    assert_eq!(fs::read_to_string(report.path()).unwrap(), "200 403 403");
    let after_exit = std::process::Command::new("curl")
        .args(["-sS", "--aws-sigv4", "aws:amz:us-east-1:s3", "-K"])
        .arg(credential.path())
        .args(["-o", "/dev/null", "-w", "%{http_code}", &own_object])
        .output()
        .unwrap();
    assert!(after_exit.status.success());
    assert_eq!(after_exit.stdout, b"403");
    fs::write(report.path(), "").unwrap();
    start.mode = Mode::Serving(2, serve(0, None));
    start.place = Some((8, 1));
    let refused = rig.ask(Request::Start(start));
    assert!(
        refused
            .iter()
            .any(|e| matches!(e, Event::Refused(c, _) if c == &serving(2))),
        "{refused:?}"
    );
    assert!(fs::read(report.path()).unwrap().is_empty());
}

#[test]
fn bucket_reader_charge_waits_for_the_worker_lease() {
    use sha2::{Digest, Sha256};
    let mut rig = rig(&[]);
    let target = Group {
        name: format!("caaaaaaaa{}", "b".repeat(32)),
        incarnation: 3,
    };
    let hash = Sha256::digest(target.name.as_bytes());
    let nonce = Attempt {
        hi: u64::from_le_bytes(hash[..8].try_into().unwrap()),
        lo: u64::from_le_bytes(hash[8..16].try_into().unwrap()),
    };
    let reader = Child {
        group: Group {
            name: format!("caaaaaaaa{}", "a".repeat(32)),
            incarnation: 2,
        },
        role: Role::Serving(1),
    };
    let drain = Request::DrainForkReader(Some(reader.clone()), target.clone(), nonce, 4);
    let response = Event::ForkReaped(Some(reader), target, nonce, 4);
    let state = rig.dir.path().join("state");
    let (_, lease) = super::fork_job::worker_lease(&state).unwrap();
    let survivor = lease.try_clone().unwrap();
    drop(lease);
    assert!(!rig.ask(drain.clone()).contains(&response));
    drop(survivor);
    assert!(rig.ask(drain).contains(&response));
}
