"""Signed generation cases in the upgrade apply harness."""
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

from synthetic_releases import RESOURCE, write_release, write_v0_tree
from upgrade_read import snapshot


def signed_launcher_law(root, target, launcher, fault, worker, versions):
    """A qualification grant must never authorize the installed production launcher."""
    import base64
    import shlex
    import signal
    import time
    A, B, C = versions

    assets = root / "assets"
    catalog = root / "catalog"
    prefix = root / "managed"
    bin_dir = root / "bin"
    for path in (assets, catalog / "tags", catalog / "records", bin_dir):
        path.mkdir(parents=True)
    environment = dict(HOME=str(root), HIRSEL_HOME=str(prefix), XDG_RUNTIME_DIR=str(root / "runtime"),
                       PATH=f"{bin_dir}:/usr/bin:/bin", LC_ALL="C")
    def openssl(*args):
        return subprocess.check_output(["openssl", *map(str, args)], cwd=root)
    def key(name):
        secret = root / name
        openssl("genpkey", "-algorithm", "ED25519", "-out", secret)
        der = openssl("pkey", "-in", secret, "-pubout", "-outform", "DER")
        assert der[:-32] == bytes.fromhex("302a300506032b6570032100")
        return secret, der[-32:]
    def signed(domain, payload, keypair):
        raw = json.dumps(payload, separators=(",", ":")).encode()
        message = root / "signing-input"
        message.write_bytes(b"hirsel.release." + domain + b".v2\0" + raw)
        signature = openssl("pkeyutl", "-sign", "-rawin", "-inkey", keypair[0], "-in", message)
        return sha256(raw).hexdigest(), json.dumps(dict(key_id=sha256(keypair[1]).hexdigest(),
            payload=base64.b64encode(raw).decode(), signature=base64.b64encode(signature).decode()))
    root_key, delegate = key("qualification-root.pem"), key("qualification-delegate.pem")
    public = root / "qualification-root.pub"
    public.write_bytes(root_key[1])
    keys = catalog / "keys.json"
    def authorization(sequence, grants):
        return signed(b"keys", dict(schema=2, sequence=sequence, keys=grants), root_key)[1]
    grant = dict(role="record", scope="*", public_key=base64.b64encode(delegate[1]).decode())
    embedded = root / "qualification-grants.json"
    helper = assets / f"hirsel-launcher-{target}"
    shutil.copyfile(launcher, helper)
    worker_name = f"hirsel-install-{target}"
    shutil.copyfile(worker, assets / worker_name)
    helpers = [dict(role=role, host=target, name=path.name, sha256=sha256(path.read_bytes()).hexdigest())
               for role, path in (("launcher",helper),("worker", assets / worker_name))]
    projects = {}
    digests = {}
    records = {}
    # A distribution may replace its launcher independently of the selected project.
    first_image = helper.read_bytes()
    update_image = first_image + b"qualified-test-image"
    pointer_key = key("qualification-pointer.pem")
    def publish_pointers(**slots):
        now = int(time.time())
        def pointer(name):
            version = slots.get(name)
            return version and json.loads(signed(b"pointer", dict(schema=2,sequence=1,valid_from=now-60,
                expires=now+3600,selector=name,tag="v"+version,record_sha256=digests[version]),pointer_key)[1])
        (catalog / "channels.json").write_text(json.dumps({name: pointer(name) for name in ("latest","stable","pre")}))
    pointer_grant = dict(role="pointer",scope="*",public_key=base64.b64encode(pointer_key[1]).decode())
    keys.write_text(authorization(1,[grant,pointer_grant]))
    embedded.write_bytes(keys.read_bytes())
    for version in (A, B, C):
        solo = root / version
        def native(archive):
            source = Path(os.environ["HIRSEL_UPGRADE_TEST_DRIVER"])
            member = tarfile.TarInfo("native/hirsel")
            member.mode, member.size = 0o755, source.stat().st_size
            with source.open("rb") as stream:
                archive.addfile(member, stream)
            manifest = b"InvalidLateSibling(\n"
            member = tarfile.TarInfo("late-project/hirsel.hcfg")
            member.mode, member.size = 0o644, len(manifest)
            archive.addfile(member, io.BytesIO(manifest))
        sums = write_release(solo, version, (target,), extra=native if version == A else None)
        tag = f"v{version}"
        archive = next(solo.glob("*.tar.gz"))
        host = dict(name=archive.name, size=archive.stat().st_size, host=target, targets=[target],
                    assets=helpers, sha256=sha256(archive.read_bytes()).hexdigest())
        shutil.copyfile(archive, assets / archive.name)
        if version == C:
            host["assets"] = [{**a,"sha256":sha256(update_image).hexdigest()} if a["role"] == "launcher"
                              else a for a in helpers]
        record = dict(schema=2, tag=tag, commit="0"*40, published_at=1700000000,
                      sums_sha256=sha256(sums).hexdigest(), hosts=[host],
                      **{"class": "pre" if "-" in version else "stable"})
        records[version] = record
        digest, envelope = signed(b"record",record,delegate)
        (catalog / "tags" / f"{tag}.json").write_text(envelope)
        (catalog / "records" / f"{digest}.json").write_text(envelope)
        project = root / f"project-{version}"
        project.mkdir()
        (project / "hirsel.hcfg").write_text(f'pkg_v1.Package(future: Extension(42), toolchain: '
            f'Some(ToolchainPin(request: "{version}", release: "{version}", record_sha256: "{digest}")))')
        projects[version], digests[version] = project, digest

    qualification = [fault, "qualify", public, embedded, catalog, assets, "--"]
    def command(args, code=0, cwd=root, input=None, **env):
        done = subprocess.run(args,cwd=cwd,env={**environment, **env},input=input,capture_output=True,text=True,timeout=120)
        assert done.returncode == code, (args,done.returncode,done.stdout,done.stderr)
        return done
    def run(*args, **kwargs):
        return command(["hirsel",*args],**kwargs)
    installed = prefix / "bin/hirsel"
    def install(home, *args, code=0, base=qualification, **env):
        return command([*base,"--as-worker","install","--prefix",home,"--no-modify-path",*args],code=code,**env)
    install(prefix,"--version",A)
    assert installed.read_bytes() == launcher.read_bytes()
    production = command([installed,"--version"],code=1,HIRSEL_OFFLINE="1")
    assert "IntegrityFailure" in production.stderr and "unauthorized signer" in production.stderr, production

    shim = bin_dir / "hirsel"
    shim.write_text("#!/bin/sh\nexec " + shlex.join([str(p) for p in qualification]
                        + ["--as-launcher",str(installed)]) + ' "$@"\n')
    shim.chmod(0o755)
    edit = root / "edit"
    edit.mkdir()
    manifest = edit / "hirsel.hcfg"
    opaque = "future: Extension(42)"
    original = f"pkg_v1.Package({opaque})"
    manifest.write_text(original)
    run("toolchain","pin",A,"--frozen",cwd=edit)
    first_pin = manifest.read_text()
    assert first_pin.replace(f'toolchain: Some(ToolchainPin(request: "v{A}", release: "{A}", record_sha256: "{digests[A]}")), ', "") == original
    run("toolchain","pin","--update","--frozen",cwd=edit)
    assert manifest.read_text() == first_pin
    manifest.write_text(original.replace(opaque,
        f'toolchain: Some(ToolchainPin(request: "0.4.2-pre", release: "0.4.2-pre", record_sha256: "{"0"*64}")), {opaque}'))
    invalid = run("toolchain","show","--json",cwd=edit,code=2)
    assert json.loads(invalid.stdout)["error"]["code"] == "UnsupportedInlineToolchain"
    old = (prefix / ".install/default.json").read_bytes()
    def upgrade(version, mode, status, code=0):
        output = run("upgrade","--version",version,*mode,"--json",code=code,cwd=projects[A])
        result = json.loads(output.stdout)
        assert (result["exit"],result["result"]["status"],result["result"]["selected"]) == (code,status,version), result
    upgrade(A,(),"current")
    upgrade(B,("--check",),"available",1)
    upgrade(B,("--dry-run",),"planned")
    assert (prefix / ".install/default.json").read_bytes() == old
    bad = assets / f"hirsel-v{B}-{target}.tar.gz"
    good = bad.read_bytes()
    bad.write_bytes(good[:len(good)//2])
    refusal = run("toolchain","default",B,code=1)
    assert "IntegrityFailure" in refusal.stderr and (prefix / ".install/default.json").read_bytes() == old
    bad.write_bytes(good)
    for barrier in ("extract","publish"):
        run("toolchain","default",B,code=-signal.SIGKILL,HIRSEL_FAULT=f"kill-after:{barrier}")
        assert (prefix / ".install/default.json").read_bytes() == old
    upgrade(B,(),"upgraded")
    upgrade(A,(),"downgraded")
    upgrade(B,(),"upgraded")
    run("toolchain","default",C)
    readers = []
    for version in (A,B):
        proc = subprocess.Popen(["hirsel","synthetic-read-after"], cwd=projects[version], env=environment,
                                stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
        physical = Path(proc.stdout.readline().strip())
        assert physical.parent.parent.name == "v" + version, physical
        readers.append((proc,physical,version))
    # Maintenance has an explicit quiescence declaration for raw historical
    # consumers. The manager must still protect the readers it can see.
    command([worker,"prune","--quiesced","--prefix",prefix])
    for proc, physical, version in readers:
        stdout,_ = proc.communicate("read\n",timeout=30)
        assert proc.returncode == 0 and stdout == (physical / RESOURCE).read_text(), (stdout,version)
    # Once those children exit, hold A solely through a real resident. Its
    # first build after prune must still read the archived project's manifest.
    physical = readers[0][1]
    resident = subprocess.Popen(["hirsel","serve"],cwd=projects[A],env=environment)
    try:
        deadline = time.monotonic() + 30
        while not list((root/"runtime/hirsel").glob("*.sock")):
            if resident.poll() is not None or time.monotonic() > deadline:
                raise AssertionError("resident did not start")
            time.sleep(.02)
        command([worker,"prune","--quiesced","--prefix",prefix])
        output = subprocess.run(["hirsel","build",physical/"late-project"],cwd=projects[A],env=environment,
                                capture_output=True,text=True,timeout=60)
        expected = f'{physical}/late-project/hirsel.hcfg: Invalid("data syntax") at  (bytes 18..19)'
        assert output.returncode == 2 and expected in output.stderr, output
        run("serve","--stop",cwd=projects[A])
        assert resident.wait(timeout=10) == 0
    finally:
        if resident.poll() is None:
            resident.terminate()
            resident.wait(timeout=10)
    command([worker,"prune","--quiesced","--prefix",prefix])
    assert not readers[0][1].exists() and readers[1][1].exists()
    run("toolchain","install",A,"--frozen")
    assert readers[0][1].is_dir()
    assert run("--version",cwd=projects[A]).stdout.splitlines()[0] == "hirsel " + A
    candidate = prefix / ".install" / f"record-{digests[A]}.json"
    authentic = candidate.read_bytes()
    candidate.write_bytes(base64.b64decode(json.loads(authentic)["payload"]))
    assert "IntegrityFailure" in run("--version",cwd=projects[A],code=1).stderr
    candidate.write_bytes(authentic)
    publish_pointers(latest=A)
    setup_law(root,target,command,catalog,assets,projects,digests,A,B)
    publish_pointers(stable=C)
    helper.write_bytes(b"damaged update")
    rejected = run("toolchain","self-update",code=1)
    assert "IntegrityFailure" in rejected.stderr and installed.read_bytes() == first_image
    helper.write_bytes(update_image)
    run("toolchain","self-update")
    assert installed.read_bytes() == update_image
    old_prefix_laws(root,target,command,install,qualification,worker,update_image,C,
                    lambda payload: signed(b"record",payload,delegate),records[C],catalog)
    # A newly learned revocation also covers stored exact releases during frozen use.
    keys.write_text(authorization(2,[pointer_grant]))
    assert "IntegrityFailure" in run("toolchain","install","stable",code=1).stderr
    assert "unauthorized signer" in run("--version",cwd=projects[A],code=1,HIRSEL_OFFLINE="1").stderr
    marker = readers[0][1] / "private-notes"
    marker.write_text("keep me")
    command([worker,"uninstall","--quiesced","--prefix",prefix])
    assert not installed.is_symlink() and marker.read_text() == "keep me"
    assert not (marker.parent / "hirsel").exists()
    native_project_services(root / "native-services",launcher,Path(os.environ["HIRSEL_UPGRADE_TEST_DRIVER"]))
    print("Signed bootstrap and two-project launch passed. Production refused the candidate; "
          "truncation, two killed writers, exact downgrade, late child reads, cached reinstall and "
          "automation setup (bounded pin, five refusals, exported archive into an offline home) passed.")


def setup_law(root, target, command, catalog, assets, projects, digests, A, B):
    """An automation job installs exactly the release its checkout or its argument names."""
    asset = assets / f"hirsel-v{A}-{target}.tar.gz"
    archive = sha256(asset.read_bytes()).hexdigest()
    def setup(job, *args, code=0, cwd=root, stdin="", **env):
        done = command(["hirsel","toolchain","setup",*args,"--json"],code=code,cwd=cwd,input=stdin,
                       HIRSEL_HOME=str(job),**env)
        out = json.loads(done.stdout)
        assert (out["exit"],out["command"]) == (code,"toolchain setup " + args[0]), out
        return out["error"] if code else out["result"]
    job = root / "job"
    checkout = (root / "runner/checkout").resolve()
    (checkout / "sub").mkdir(parents=True)
    # Discovery that walks past the checkout adopts a pin left in the runner's own directories.
    shutil.copyfile(projects[B] / "hirsel.hcfg", checkout.parent / "hirsel.hcfg")
    stray = setup(job,"resolve","--checkout-root",checkout,code=2,cwd=checkout / "sub")
    assert stray["field"] == "toolchain", stray
    shutil.copyfile(projects[A] / "hirsel.hcfg", checkout / "hirsel.hcfg")
    pinned = setup(job,"resolve","--checkout-root",checkout,cwd=checkout / "sub")
    assert (pinned["source"],pinned["record_sha256"],pinned["archive_sha256"],pinned["installed"]) \
        == ("project",digests[A],archive,False), pinned
    assert pinned["pin"]["path"] == str(checkout / "hirsel.hcfg"), pinned
    # An explicit version must win over the pin without hiding the pin from the job.
    chosen = setup(job,"resolve","--version",B,"--checkout-root",checkout,cwd=checkout)
    assert (chosen["source"],chosen["record_sha256"],chosen["pin"]["record_sha256"]) \
        == ("argument",digests[B],digests[A]), chosen
    # `latest` read as another channel's slot would find that slot empty here.
    assert setup(job,"resolve","--version","latest")["tag"] == "v" + A
    assert not (job / "toolchains").exists()

    # Each refusal below must leave no generation: a job that ignores the exit
    # status would otherwise run a compiler that failed its check.
    refused = root / "job-refused"
    setup(refused,"resolve","--version",A)
    record = ("install","--record",digests[A])
    def refuse(field, *args, code=1, **env):
        error = setup(refused,*record,*args,code=code,**env)
        assert (error["code"],error["field"]) == ("InvalidInput" if code == 2 else "IntegrityFailure",field), error
        assert not (refused / "toolchains").exists(), field
    refuse("targets","--targets","mips-unknown-none",code=2)
    refuse("checksum","--checksum",digests[A])
    tampered = root / "tampered.tar.gz"
    data = bytearray(asset.read_bytes())
    data[len(data) // 2] ^= 1
    tampered.write_bytes(data)
    refuse("archive","--archive",tampered,HIRSEL_OFFLINE="1")
    assert not (refused / ".install/archives").exists()
    statement = assets / (asset.name + ".attestation.json")
    attested = ("--verify","signature+attestation")
    refuse("verify",*attested)
    for invalid in (dict(sha256=archive,commit="1"*40), dict(sha256=digests[A],commit="0"*40)):
        statement.write_text(json.dumps(invalid))
        refuse("verify",*attested)
    statement.write_text(json.dumps(dict(sha256=archive,commit="0"*40)))
    exported = root / "exported.tar.gz"
    first = setup(refused,*record,*attested,"--checksum",archive,"--export-archive",exported)
    assert first["installed"] and exported.read_bytes() == asset.read_bytes(), first

    # An empty offline home takes its decision from published statements and
    # its compiler from the exported bytes, and ends with the same tree.
    def tree(path):
        return {str(p.relative_to(path)): os.readlink(p) if p.is_symlink() else p.is_file() and sha256(p.read_bytes()).hexdigest()
                for p in path.rglob("*") if p.name != "install-receipt.json"}
    seeded = root / "job-seeded"
    offline = dict(HIRSEL_OFFLINE="1")
    assert setup(seeded,"resolve","--catalog",catalog,"--checkout-root",checkout,cwd=checkout,**offline)["record_sha256"] == digests[A]
    second = setup(seeded,*record,"--archive",exported,**offline)
    assert second["reused"] == "archive" and tree(Path(second["root"])) == tree(Path(first["root"])), second
    selected = command(["hirsel","--version"],cwd=root,HIRSEL_HOME=str(seeded),HIRSEL_TOOLCHAIN="record:" + digests[A],**offline)
    assert selected.stdout.splitlines()[0] == "hirsel " + A


def old_prefix_laws(root, target, command, install, qualification, worker, image, selected, sign, record, catalog):
    """Prefixes the retired `current`-link installer wrote, and records without a launcher."""
    import signal
    release = root / "retired"
    owner = dict(v=1, install_id="a" * 32)

    def retired(name, version, records=True):
        home = root / name
        write_release(release, version, (target,))
        write_v0_tree(home, release, version, target)
        if records:
            (home / ".install").mkdir(mode=0o700)
            (home / ".install/owner.json").write_text(json.dumps(owner))
            (home / ".install/history.json").write_text("[]")
        return home

    def version(argv, **env):
        return command([*argv,"--version"],**env).stdout.splitlines()[0]

    def launched(home):
        return version([*qualification,"--as-launcher",home/"bin/hirsel"],HIRSEL_HOME=str(home))

    # Bug: a move that claimed the prefix before the new compiler was in place
    # left `bin/hirsel` dead after a crash, and a rerun could not finish it.
    home = retired("retired prefix","0.9.0")
    before = snapshot(home)
    install(home,"--version",selected,"--check",code=1)
    install(home,"--version",selected,"--dry-run")
    assert snapshot(home) == before
    install(home,"--version",selected,code=-signal.SIGKILL,HIRSEL_FAULT="kill-after:extract")
    assert version([home/"bin/hirsel"]) == "hirsel 0.9.0"
    install(home,"--version",selected)
    assert (home/"bin/hirsel").read_bytes() == image and not (home/"current").is_symlink()
    assert json.loads((home/".install/owner.json").read_text()) == dict(owner, v=2)
    assert launched(home) == "hirsel " + selected
    # Bug: the retired generations, which no launcher lease covers, outlived
    # every later prune and uninstall.
    command([worker,"prune","--quiesced","--prefix",home])
    assert not (home/"versions").exists() and launched(home) == "hirsel " + selected

    # Bug: a moving channel took a prefix that was ahead of it back to an
    # earlier release as a side effect of changing layout.
    ahead = retired("ahead prefix","3.0.0")
    before = snapshot(ahead)
    refused = install(ahead,code=1)
    assert "ReleaseMissing" in refused.stderr and "v3.0.0" in refused.stderr, refused
    assert snapshot(ahead) == before

    # Bug: adopting a prefix with no installer records, or with an unfinished
    # install, let the launcher own files nothing accounts for.
    unrecorded = retired("unrecorded prefix","0.9.0",records=False)
    unfinished = retired("unfinished prefix","0.9.0")
    (unfinished/".install/pending.json").write_text("{}")
    for home in (unrecorded,unfinished):
        before = snapshot(home)
        for mode in ((),("--check",),("--dry-run",)):
            refused = install(home,"--version",selected,*mode,code=1)
            assert "UnownedPrefix" in refused.stderr, refused
            assert refused.stderr.splitlines()[-1] == ("next curl -fsSL https://hirsel.ai/install.sh | "
                f"env HIRSEL_INSTALL_DIR='{home}-hirsel' sh"), refused
        assert snapshot(home) == before and version([home/"bin/hirsel"]) == "hirsel 0.9.0"

    # Bug: a release whose signed record binds no launcher for this host was
    # installed with a launcher image nothing vouches for.
    bare = root / "bare-catalog"
    shutil.copytree(catalog,bare)
    host = record["hosts"][0]
    payload = dict(record,hosts=[dict(host,assets=[a for a in host["assets"] if a["role"] != "launcher"])])
    digest, envelope = sign(payload)
    (bare/"tags"/f"{record['tag']}.json").write_text(envelope)
    (bare/"records"/f"{digest}.json").write_text(envelope)
    unbound = [*qualification[:4],bare,*qualification[5:]]
    fresh = root / "unbound fresh"
    home = retired("unbound prefix","0.9.0")
    before = snapshot(home)
    for target_home in (fresh,home):
        for mode in ((),("--check",),("--dry-run",)):
            refused = install(target_home,"--version",selected,*mode,code=1,base=unbound)
            assert "ReleaseMissing" in refused.stderr and "launcher" in refused.stderr, refused
    assert snapshot(home) == before and not (fresh/"bin").exists()


def native_project_services(directory, launcher, source):
    """Identical compiler builds at different physical roots must have independent residents."""
    import time

    bin_dir = directory / "bin"
    bin_dir.mkdir(parents=True)
    shutil.copy2(launcher, bin_dir / "hirsel")
    env = dict(PATH=f"{bin_dir}:/usr/bin:/bin", HOME=str(directory),
               HIRSEL_HOME=str(directory/"home"), XDG_RUNTIME_DIR=str(directory/"runtime"))

    def run(cwd, *args):
        return subprocess.run(["hirsel",*args], cwd=cwd, env=env, check=True, capture_output=True,timeout=30)

    def send(proc, method, ident, params=None):
        message = dict(jsonrpc="2.0",method=method)
        if ident is not None:
            message["id"] = ident
        if params is not None:
            message["params"] = params
        data = json.dumps(message).encode()
        proc.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode()+data)
        proc.stdin.flush()

    def receive(proc):
        length = None
        while line := proc.stdout.readline():
            if line == b"\r\n":
                break
            if line.lower().startswith(b"content-length:"):
                length = int(line.split(b":")[1])
        assert length is not None, proc.poll()
        return json.loads(proc.stdout.read(length))

    services = []
    try:
        for name in ("a","b"):
            project = directory / f"project-{name}"
            project.mkdir()
            compiler = directory / name / "hirsel"
            compiler.parent.mkdir()
            shutil.copy2(source,compiler)
            run(project,"toolchain","override","set",str(compiler))
            daemon = subprocess.Popen(["hirsel","serve"],cwd=project,env=env)
            editor = subprocess.Popen(["hirsel","lsp"],cwd=project,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE)
            services.append((project,daemon,editor))
            send(editor,"initialize",1,{"processId":None,"rootUri":project.as_uri(),"capabilities":{}})
            assert "capabilities" in receive(editor)["result"]
            if sys.platform == "linux":
                assert Path(f"/proc/{editor.pid}/exe").resolve() == compiler
        # Both listeners have passed startup once both sockets exist.
        deadline = time.monotonic()+30
        while len(list((directory/"runtime/hirsel").glob("*.sock"))) != 2:
            if time.monotonic() > deadline or any(daemon.poll() is not None for _,daemon,_ in services):
                raise AssertionError("resident compilers did not start independently")
            time.sleep(.02)
        for i,(project,daemon,editor) in enumerate(services):
            run(project,"serve","--stop")
            assert daemon.wait(timeout=10) == 0
            if i == 0:
                assert services[1][1].poll() is None
            send(editor,"shutdown",2)
            assert receive(editor)["id"] == 2
            send(editor,"exit",None)
            assert editor.wait(timeout=10) == 0
    finally:
        for _,daemon,editor in services:
            for process in (daemon,editor):
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=10)
