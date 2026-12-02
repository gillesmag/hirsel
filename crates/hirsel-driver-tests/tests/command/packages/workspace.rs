//! `hirsel build --workspace` (cli.md, Building a workspace): every member in
//! one compiler session, each built as it builds alone.
use crate::PackageLaw;

/// Members of the workspace `ws` that each encode a different row through
/// std, the package they share, and `bad`, whose main does not check.
fn workspace_members(law: &PackageLaw, members: &[&str]) {
    let listed: Vec<String> = members.iter().map(|member| format!("{member:?}")).collect();
    law.write(
        "ws/hirsel.hcfg",
        format!("pkg_v1.Workspace(members: [{}])\n", listed.join(", ")),
    );
    for (n, member) in members.iter().enumerate() {
        law.manifest(
            &format!("ws/{member}"),
            &format!("local/{member}"),
            "1.0.0",
            r#"sources: [("main.hirsel", "main")], dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
        );
        let main = if *member == "bad" {
            "pub fn main() -> Result[(), Exit] { true }\n".to_owned()
        } else {
            format!(
                "pub type Row: codec {{ value: u64, tag: u{} }}\n\
                 pub fn main() -> Result[(), Exit] {{\n    \
                 let mut out: Bytes = list.new()\n    \
                 let c: std.codec.Codec[Row] = std.codec.of()\n    \
                 result.unwrap(std.codec.encode(c, mut out, Row(value: {n}, tag: 1)))\n    \
                 if out[0] == {n} {{ Ok(()) }} else {{ Error(Exit(status: 1)) }}\n}}\n",
                8 << n
            )
        };
        law.write(&format!("ws/{member}/main.hirsel"), main);
    }
    PackageLaw::pass(law.run(&["lock", "ws"]));
}

/// `law.run(args)` under HIRSEL_JOBS=`jobs`, from empty compiler, code and
/// content stores.
fn cold(law: &PackageLaw, args: &[&str], jobs: &str) -> (Option<i32>, String, String) {
    for store in ["compiler-store", "code-store", "cache"] {
        let _ = std::fs::remove_dir_all(law.path(store));
    }
    let mut command = law.command(args, "packages");
    command.env("HIRSEL_JOBS", jobs);
    PackageLaw::output(command)
}

/// The bug class: a shared session leaks state between members, so a member
/// builds differently in the workspace than alone (a derivation one member
/// made, keyed short of what it read, handed to another; a member's previous
/// result taken as another's). Oracle: each member built alone, serially,
/// into empty stores. `--workspace` at four jobs builds each member's
/// executable to the same bytes.
#[test]
fn workspace_members_build_the_bytes_each_builds_alone() {
    let law = PackageLaw::new();
    let members = ["a", "b", "c"];
    workspace_members(&law, &members);
    PackageLaw::pass(cold(&law, &["build", "--workspace", "ws"], "4"));
    let together: Vec<Vec<u8>> = members
        .iter()
        .map(|member| std::fs::read(law.path(&format!("ws/{member}/program"))).unwrap())
        .collect();
    for (member, together) in members.iter().zip(together) {
        let directory = format!("ws/{member}");
        let program = format!("{directory}/program");
        std::fs::remove_file(law.path(&program)).unwrap();
        PackageLaw::pass(cold(&law, &["build", &directory, "-o", &program], "1"));
        assert!(
            std::fs::read(law.path(&program)).unwrap() == together,
            "{member}: the workspace's executable is not the one it builds alone"
        );
        // A development `build -o` runs without the store that built it: an ELF
        // image whose detached DWARF is `.hirsel-debug/DIGEST.debug` beside it
        // (docs/spec/profiling.md). Bug: one delivered as a slab script that
        // names the store's host, with no debug file.
        match hirsel_core_driver::host::HOST_TARGET.os() {
            hirsel_core_layout::Os::Linux => {}
            hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => continue,
        }
        let image = std::fs::read(law.path(&program)).unwrap();
        assert!(image.starts_with(b"\x7fELF"), "{member}: not an ELF image");
        let debug: Vec<_> = std::fs::read_dir(law.path(&format!("{directory}/.hirsel-debug")))
            .unwrap_or_else(|error| panic!("{member}: no .hirsel-debug: {error}"))
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            matches!(&debug[..], [name] if name.len() == 70
                && name.ends_with(".debug")
                && name[..64].bytes().all(|b| b.is_ascii_hexdigit())),
            "{member}: {debug:?}"
        );
    }
}

/// A member that fails check fails as it does alone, and the members after
/// it still build. Bug: the first failure ends the session (the jobs pool
/// stops at a failed task), or a member's output or exit lands on another.
/// Oracle: each member's request alone; the workspace prints each one's
/// output after its name, in member order, and exits with the failure's code.
#[test]
fn a_workspace_member_that_fails_check_fails_alone_and_the_rest_build() {
    let law = PackageLaw::new();
    let members = ["a", "bad", "c"];
    workspace_members(&law, &members);
    let (status, stdout, stderr) = cold(&law, &["build", "--workspace", "ws"], "4");
    let (mut out, mut err, mut failed) = (String::new(), String::new(), None);
    for member in members {
        let directory = format!("ws/{member}");
        let program = format!("{directory}/program");
        let alone = cold(&law, &["build", &directory, "-o", &program], "1");
        out += &format!("== {member}\n{}", alone.1);
        err += &alone.2;
        if alone.0 != Some(0) {
            failed = Some((member, alone.0.unwrap()));
        }
    }
    let (member, code) = failed.expect("bad fails alone");
    assert_eq!(member, "bad");
    err += &format!("hirsel: members that failed: bad (exit {code})\n");
    assert_eq!((status, stdout, stderr), (Some(code), out, err));
}
