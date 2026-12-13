fn build_copy_filter(image: &Path) {
    // macOS kills relocated system executables. Pin a native copy filter built
    // in the work directory so deleting that directory removes the host image.
    let source = image.with_extension("c");
    std::fs::write(
        &source,
        r#"#include <stdio.h>
#include <errno.h>
#include <signal.h>
#include <fcntl.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <string.h>
#include <unistd.h>

static void leader_term(int signal) { (void)signal; _exit(23); }

static void worker_term(int signal) {
    (void)signal;
    if (write(1, "T", 1) != 1) _exit(4);
}

static int group(void) {
    if (signal(SIGTERM, leader_term) == SIG_ERR) return 1;
    pid_t worker = fork();
    if (worker < 0) return 2;
    if (worker == 0) {
        if (signal(SIGTERM, worker_term) == SIG_ERR || write(1, "!", 1) != 1) _exit(3);
    }
    for (;;) pause();
}

static int fill(int fd, char byte, unsigned blocks) {
    char data[4096];
    memset(data, byte, sizeof(data));
    for (unsigned i = 0; i < blocks; ++i) {
        if (write(fd, data, sizeof(data)) != sizeof(data)) return 1;
    }
    return 0;
}

static int drain(void) {
    if (fill(1, 'o', 64) || fill(2, 'e', 32)) return 1;
    pid_t worker = fork();
    if (worker < 0) return 2;
    if (worker == 0) for (;;) pause();
    return 23;
}

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "group") == 0) return group();
    if (argc == 2 && strcmp(argv[1], "drain") == 0) return drain();
    if (argc == 2 && strcmp(argv[1], "hold") == 0) {
        FILE *pid = fopen("held.pid", "w");
        if (!pid || fprintf(pid, "%ld", (long)getpid()) < 0 || fclose(pid)) return 2;
        if (write(1, "!", 1) != 1) return 3;
        for (;;) pause();
    }
    if (argc == 2 && strcmp(argv[1], "reaped") == 0) {
        FILE *file = fopen("held.pid", "r");
        long pid;
        if (!file || fscanf(file, "%ld", &pid) != 1 || fclose(file)) return 4;
        // getpgid can still find a zombie. Only ESRCH proves the child was reaped.
        while (getpgid((pid_t)pid) >= 0) usleep(1000);
        return errno == ESRCH ? 0 : 5;
    }
    int tty = open("/dev/tty", O_RDWR | O_NOCTTY);
    if (getpid() != getpgrp() || getsid(0) != getpid() || getsid(getppid()) == getsid(0)) return 18;
    if (isatty(0)) {
        struct winsize size;
        if (tty < 0 || !isatty(1) || !isatty(2) || tcgetpgrp(tty) != getpid()) return 19;
        if (ioctl(tty, TIOCGWINSZ, &size) || size.ws_col != 300 || size.ws_row != 70) return 20;
        if (write(2, "T", 1) != 1 || getchar() == EOF) return 21;
        if (ioctl(tty, TIOCGWINSZ, &size) || size.ws_col != 132 || size.ws_row != 43) return 22;
        close(tty);
        return 42;
    }
    if (tty >= 0) return 23;
    int c;
    while ((c = getchar()) != EOF) {
        if (putchar(c) == EOF) return 1;
    }
    return ferror(stdin) || fflush(stdout) ? 1 : 37;
}
"#,
    )
    .unwrap();
    let options = native_options(Backend::Cranelift, image.parent().unwrap());
    command(
        Command::new(options.link.driver())
            .arg(&source)
            .arg("-o")
            .arg(image),
    )
    .unwrap();
}

/// The replay has neither the copied executable nor the Unix root used by the
/// recorded run. It must recover the child, pipes and packet only from tape.
#[test]
fn exec_unix_recording_replays_without_host_resources() {
    use hirsel_core_net::{GrantRule, UnixDirection, UnixRule};
    use hirsel_pkg::package_content::archive_digest;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let image = work.join("image");
    build_copy_filter(&image);
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&std::fs::read(&image).unwrap()));
    let policy = work.join("policy.hcfg");
    // Empty forms use three input bytes each and four snapshot bytes each.
    // Keep the policy under the config limit and the snapshot over a tape block.
    let empty_forms = "[],".repeat(16 * 1024);
    let unused_arg = "x".repeat(hirsel_tape_format::MAX_LEN - 56 * 1024);
    std::fs::write(
        &policy,
        format!(
            "exec_v1.Policy(profiles: [(\"cat\", Profile(image: {:?}, sha256: \"{pin}\", argv0: \"cat\", args: [{empty_forms}[Lit(\"hold\")], [Lit(\"reaped\")], [Lit(\"group\")], [Lit(\"drain\")], [Lit(\"{unused_arg}\")]], env: [], dirs: [(\"work\", {:?})], terminal: true))])",
            image.to_str().unwrap(),
            work.to_str().unwrap(),
        ),
    )
    .unwrap();
    let request =
        hirsel_core_net::exec::Request::parse(&format!("{} cat", policy.display())).unwrap();
    let digest = request.load().unwrap().digest;
    let source =
        std::fs::read_to_string(root.join("core/front/fixtures/recording/exec-unix.hirsel"))
            .unwrap();
    let mut inputs = source_request(&source, dir.path());
    inputs.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    inputs.inputs.packages[0].dependencies.push(package("std"));
    inputs
        .inputs
        .packages
        .push(CheckRequest::source_std(&root.join("core/std")).unwrap());
    let checked = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(inputs, &mut Meter::new(false))
        .unwrap();
    assert!(
        checked.accepted(),
        "{:?} {:?}",
        checked.diagnostics,
        checked.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.runtime = PathBuf::from(env_record_runtime());
    options.recording = true;
    options.output = dir.path().join("record");
    options.grant_mask = (1 << grant_kind("Net").unwrap())
        | (1 << grant_kind("Clock").unwrap())
        | (1 << grant_kind("Tasks").unwrap());
    exec_bindings(&mut options).push(hirsel_pkg::exec_binding::ExecBinding {
        request,
        policy: Some(digest),
        base: hirsel_pkg::exec_binding::PolicyBase::Cwd,
    });
    options
        .unix_roots
        .insert("work".into(), work.to_str().unwrap().into());
    options.net_rules = [UnixDirection::Bind, UnixDirection::Send]
        .into_iter()
        .map(|direction| GrantRule::Unix(UnixRule::new(direction, "work", "packet").unwrap()))
        .collect();
    let executable = checked.build(&entry, &options).unwrap().executable;
    let tape = dir.path().join("run.tape");
    let mut record = Command::new(executable);
    options.exec_grants_mut()[0].approve(&mut record);
    let recorded = record.env("HIRSEL_RECORD", &tape).output().unwrap();
    assert_eq!(
        recorded.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&recorded.stderr)
    );
    let sealed = std::fs::read(&tape).unwrap();
    let frames = rl8_root_frames(&tape);
    let spawns = frames
        .iter()
        .filter(|frame| {
            matches!(
                frame,
                hirsel_tape_format::Frame::Issue {
                    op: hirsel_tape_format::op::EXEC_SPAWN,
                    ..
                } | hirsel_tape_format::Frame::Op {
                    op: hirsel_tape_format::op::EXEC_SPAWN,
                    ..
                }
            )
        })
        .count();
    assert_eq!(spawns, 7, "six Streams and one Terminal reach the tape");
    use hirsel_core_ids::host_op::{CLOSE, EXEC_SIGNAL, EXEC_WAIT, SLEEP_UNTIL};
    use hirsel_tape_format::{Args, Frame, Status};
    let controls: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Op { op, object, .. } | Frame::Issue { op, object, .. }
                if matches!(*op, EXEC_WAIT | EXEC_SIGNAL | SLEEP_UNTIL) =>
            {
                Some((*op, *object))
            }
            _ => None,
        })
        .collect();
    assert!(
        matches!(controls.as_slice(), [
            (EXEC_WAIT, a), (EXEC_SIGNAL, b), (EXEC_SIGNAL, c), (EXEC_WAIT, d), (EXEC_WAIT, _),
            (EXEC_WAIT, e), (EXEC_SIGNAL, f), (EXEC_WAIT, g), (SLEEP_UNTIL, _),
            (EXEC_SIGNAL, h), (EXEC_WAIT, i), (EXEC_WAIT, t), (EXEC_SIGNAL, u)
        ] if a == b && c == d && a != c && e == f && e == g && e == h && e != i && t == u && t != i),
        "{controls:?}"
    );
    let (_, sweep_proc) = controls[5];
    let signals: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Op {
                op: EXEC_SIGNAL,
                object,
                args,
                out,
                ..
            } if *object == sweep_proc => Some((args, out.status)),
            _ => None,
        })
        .collect();
    assert_eq!(
        signals,
        [(&Args::of(&[1]), Status::Ok), (&Args::of(&[2]), Status::Ok)]
    );
    assert!(frames.iter().any(|frame| matches!(frame,
        Frame::Op { op: EXEC_WAIT, object, out, .. } if *object == sweep_proc && out.status == Status::TimedOut
    )));
    assert_eq!(
        frames
            .iter()
            .filter(|frame| matches!(frame,
                Frame::Op { op: CLOSE, object, .. } if *object == sweep_proc
            ))
            .count(),
        1
    );
    assert!(frames.iter().any(|frame| {
        matches!(frame, hirsel_tape_format::Frame::Grant { body: hirsel_tape_format::GrantBody::Exec(bytes), .. }
            if bytes.len() > hirsel_tape_format::MAX_LEN
                && hirsel_tape_format::exec_snapshot_rules(bytes).is_ok())
    }));
    std::fs::remove_dir_all(&work).unwrap();

    options.output = dir.path().join("replay");
    options.runtime = env_observe_runtime();
    exec_bindings(&mut options).clear();
    options.net_rules.clear();
    options.unix_roots.clear();
    options.grant_mask = 0;
    options.replay = Some(crate::ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: false,
    });
    let replay = checked.build(&entry, &options).unwrap().executable;
    let (status, _, stderr) = observed_tape_run(&replay, &[]);
    assert_eq!(status, Some(0), "{stderr}");
    assert!(!work.exists());
    assert_eq!(std::fs::read(tape).unwrap(), sealed);
}
