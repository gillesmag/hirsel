use super::*;
use std::process::{Command, Output};

const CHILD: &str = "HIRSEL_GUARD_TEST_CHILD";

fn child(test: &str, env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1");
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

#[test]
fn limits_parse_as_bytes_or_binary_units() {
    assert_eq!(parse_limit(b"4G"), Some(4 << 30));
    assert_eq!(parse_limit(b"512M"), Some(512 << 20));
    assert_eq!(parse_limit(b"2883584K"), Some(2883584 << 10));
    assert_eq!(parse_limit(b"1T"), Some(1 << 40));
    assert_eq!(parse_limit(b"4096"), Some(4096));
    for bad in [
        &b""[..],
        b"0",
        b"04G",
        b"4GB",
        b"4g",
        b"G",
        b"-1",
        b"4 G",
        b"99999999999T",
    ] {
        assert_eq!(parse_limit(bad), None, "{}", String::from_utf8_lossy(bad));
    }
}

#[test]
fn exhaustion_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    if std::env::var_os("HIRSEL_GUARD_TEST_OWNER").is_some() {
        let owner = admission::Owner::new(admission::OwnerKind::SessionTypes);
        let budget = admission::host_budget().0;
        let _held = budget.reserve(budget.free()).unwrap();
        let _scope = owner.enter();
        let block = std::hint::black_box(vec![0u8; 4096]);
        println!("unadmitted owner published {} bytes", block.len());
        return;
    }
    let mut blocks = vec![];
    for _ in 0..64 {
        let block = vec![1u8; 4 << 20];
        blocks.push(block);
    }
    println!("allocated {} blocks", blocks.len());
}

#[test]
fn an_allocation_past_the_limit_ends_the_process_with_the_message() {
    let output = child(
        "tests::exhaustion_child",
        &[("HIRSEL_MEMORY_LIMIT", "128M")],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(EXIT_STATUS), "{stderr}");
    assert!(
        stderr.contains("hirsel: memory limit 128M reached (HIRSEL_MEMORY_LIMIT); allocating "),
        "{stderr}"
    );
    assert!(
        stderr.contains(" more bytes failed with a resident peak of "),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("allocated"));
}

#[test]
fn process_owner_denial_refuses_before_allocation_and_publication() {
    let output = child(
        "tests::exhaustion_child",
        &[
            ("HIRSEL_MEMORY_LIMIT", "128M"),
            ("HIRSEL_GUARD_TEST_OWNER", "full"),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(EXIT_STATUS), "{stderr}");
    assert!(
        stderr.contains("process query allowance exhausted; owner session type interner"),
        "{stderr}"
    );
    assert!(
        stderr.contains("reserved; retained growth was refused\n"),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("unadmitted owner published"));
}

#[cfg(debug_assertions)]
#[test]
fn section_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let alloc = std::env::var_os("HIRSEL_GUARD_TEST_SECTION").is_some_and(|call| call == "alloc");
    let held = std::hint::black_box(vec![1u8; 64]);
    section(true);
    if alloc {
        drop(std::hint::black_box(vec![2u8; 64]));
    } else {
        drop(held);
    }
    section(false);
    println!("section call returned");
}

#[cfg(debug_assertions)]
#[test]
fn an_allocation_or_free_inside_a_section_ends_a_debug_build() {
    for call in ["alloc", "free"] {
        let output = child(
            "tests::section_child",
            &[("HIRSEL_GUARD_TEST_SECTION", call)],
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(SECTION_STATUS),
            "{call}: {stderr}"
        );
        assert!(
            stderr.contains("hirsel: 64 bytes allocated or freed inside a Free recorder section"),
            "{call}: {stderr}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("returned"));
    }
}

#[test]
fn a_malformed_limit_is_refused_before_any_work() {
    let output = child("tests::exhaustion_child", &[("HIRSEL_MEMORY_LIMIT", "4GB")]);
    assert_eq!(output.status.code(), Some(USAGE_STATUS));
    assert!(String::from_utf8_lossy(&output.stderr).contains("HIRSEL_MEMORY_LIMIT=4GB is not"));
}

#[test]
fn nine_mib_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    println!("starting allocation");
    std::hint::black_box(vec![1u8; 9 << 20]);
    println!("allocation returned");
}

#[test]
fn an_eight_mib_limit_cannot_allow_a_nine_mib_allocation() {
    let output = child("tests::nine_mib_child", &[("HIRSEL_MEMORY_LIMIT", "8M")]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if host::KERNEL_LIMIT {
        assert_eq!(
            output.status.code(),
            Some(EXIT_STATUS),
            "{stdout}\n{stderr}"
        );
        assert!(
            stderr.contains(
                "memory limit 8M reached (HIRSEL_MEMORY_LIMIT); allocating 9437184 more bytes failed"
            ),
            "{stderr}"
        );
        assert!(!stdout.contains("allocation returned"), "{stdout}");
    } else {
        assert_eq!(
            output.status.code(),
            Some(USAGE_STATUS),
            "{stdout}\n{stderr}"
        );
        assert!(
            stderr.contains(
                "HIRSEL_MEMORY_LIMIT=8M must be a multiple of the allocator's 32 MiB arena block"
            ),
            "{stderr}"
        );
        assert!(!stdout.contains("starting allocation"), "{stdout}");
    }
}

#[test]
fn a_thread_stack_past_the_limit_ends_the_process_with_the_message() {
    let output = child("tests::stack_child", &[("HIRSEL_MEMORY_LIMIT", "64M")]);
    if !host::KERNEL_LIMIT {
        assert!(String::from_utf8_lossy(&output.stdout).contains("stack accepted"));
        return;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(EXIT_STATUS), "{stderr}");
    assert!(
        stderr.contains(
            "hirsel: memory limit 64M reached (HIRSEL_MEMORY_LIMIT); allocating 134217728 more"
        ),
        "{stderr}"
    );
    let output = child("tests::stack_child", &[("HIRSEL_MEMORY_LIMIT", "768M")]);
    assert!(String::from_utf8_lossy(&output.stdout).contains("stack accepted"));
}

#[test]
fn stack_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(|| ());
    match spawned {
        Ok(thread) => {
            thread.join().unwrap();
            println!("stack accepted");
        }
        Err(error) => spawn_failed(128 << 20, error),
    }
}

#[test]
fn an_in_order_pool_stack_past_the_limit_ends_the_process_with_the_message() {
    let output = child("tests::pool_stack_child", &[("HIRSEL_MEMORY_LIMIT", "64M")]);
    if !host::KERNEL_LIMIT {
        assert!(String::from_utf8_lossy(&output.stdout).contains("pool accepted"));
        return;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(EXIT_STATUS), "{stderr}");
    assert!(
        stderr.contains(
            "hirsel: memory limit 64M reached (HIRSEL_MEMORY_LIMIT); allocating 134217728 more"
        ),
        "{stderr}"
    );
    let output = child(
        "tests::pool_stack_child",
        &[("HIRSEL_MEMORY_LIMIT", "768M")],
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("pool accepted"));
}

#[test]
fn pool_stack_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let values: Vec<usize> = in_order_on(
        Pool {
            threads: 2,
            stack: 128 << 20,
        },
        vec![1usize, 2usize],
        |x| Ok::<_, std::io::Error>(x + 1),
    )
    .unwrap();
    assert_eq!(values, vec![2, 3]);
    println!("pool accepted");
}

#[test]
fn an_os_enomem_under_the_limit_ends_the_process_with_the_message() {
    let output = child("tests::os_enomem_child", &[("HIRSEL_MEMORY_LIMIT", "64M")]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(EXIT_STATUS), "{stderr}");
    assert!(
        stderr.contains(
            "hirsel: memory limit 64M reached (HIRSEL_MEMORY_LIMIT); host failed to allocate (ENOMEM)"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("while preparing workspace tests for ./packages/control"),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("enomem returned"));
}

#[test]
fn os_enomem_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    exit_on_os_exhausted(&std::io::Error::new(
        std::io::ErrorKind::OutOfMemory,
        "synthetic limit",
    ));
    let _context = process_memory_context(format_args!(
        "preparing workspace tests for ./packages/control"
    ));
    std::thread::spawn(|| exit_on_os_exhausted(&std::io::Error::from_raw_os_error(libc::ENOMEM)))
        .join()
        .unwrap();
    println!("enomem returned");
}

#[test]
fn child_processes_inherit_the_limit_and_cannot_raise_it() {
    let output = child(
        "tests::inheritance_child",
        &[("HIRSEL_MEMORY_LIMIT", "96M")],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !host::KERNEL_LIMIT {
        assert!(stdout.contains("guarded soft 100663296\n"), "{stdout}");
        return;
    }
    assert!(stdout.contains("shell soft 98304\n"), "{stdout}");
    assert!(stdout.contains("guarded soft 100663296\n"), "{stdout}");
    assert!(stdout.contains("sanitized soft equals hard\n"), "{stdout}");
}

#[test]
fn inheritance_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    if !host::KERNEL_LIMIT {
        let guarded = child("tests::soft_limit_child", &[]);
        print!("{}", String::from_utf8_lossy(&guarded.stdout));
        return;
    }
    let shell = Command::new("/bin/sh")
        .args(["-c", "echo shell soft $(ulimit -S -d)"])
        .output()
        .unwrap();
    print!("{}", String::from_utf8_lossy(&shell.stdout));
    let guarded = child("tests::soft_limit_child", &[("HIRSEL_MEMORY_LIMIT", "8G")]);
    print!("{}", String::from_utf8_lossy(&guarded.stdout));
    let lifted = sanitized(Command::new("/bin/sh").args([
        "-c",
        "[ \"$(ulimit -S -d)\" = \"$(ulimit -H -d)\" ] && echo sanitized soft equals hard",
    ]))
    .output()
    .unwrap();
    print!("{}", String::from_utf8_lossy(&lifted.stdout));
}

#[test]
fn soft_limit_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let _ = Box::new(0u8);
    println!("guarded soft {}", host::limit().unwrap_or(u64::MAX));
}

#[test]
fn growing_workers_join_in_order_and_return_the_first_error() {
    use std::sync::Barrier;
    let pool = Pool {
        threads: 3,
        stack: JOB_STACK,
    };
    let together = Barrier::new(3);
    let values = in_order_growing(
        pool,
        1,
        (0..5).collect(),
        |i| i < 2,
        |i| {
            if i >= 2 {
                together.wait();
            }
            Ok::<_, std::io::Error>(i)
        },
    )
    .unwrap();
    assert_eq!(values, [0, 1, 2, 3, 4]);

    let together = Barrier::new(2);
    let error = in_order_growing(
        pool,
        1,
        (0..3).collect(),
        |i| i == 0,
        |i| {
            if i == 0 {
                return Ok(());
            }
            together.wait();
            Err(std::io::Error::other(i.to_string()))
        },
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "1");
}
