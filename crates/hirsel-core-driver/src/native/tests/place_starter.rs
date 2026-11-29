use super::{Dev, File, PackageLaw, Path, fs};
use std::{process::Command, time::Instant};

fn checked(command: &mut Command) {
    let started = Instant::now();
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("{command:?} took {:.3}s", started.elapsed().as_secs_f64());
    eprint!("{}", String::from_utf8_lossy(&output.stdout));
}

#[test]
fn generated_place_serves_authenticated_rows() {
    let law = PackageLaw::new();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let driver = workspace
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let runtime = workspace
        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap())
        .canonicalize()
        .unwrap();
    let kit = workspace
        .join(std::env::var_os("HIRSEL_LINK_KIT").unwrap())
        .canonicalize()
        .unwrap();
    let packages = workspace.join(std::env::var_os("HIRSEL_PLACE_TEST_PACKAGES").unwrap());
    let prefix = law.path("install");
    checked(
        Command::new(&driver)
            .args(["std-product", "--install"])
            .arg(&prefix)
            .arg("--runtime")
            .arg(runtime)
            .arg("--link-kit")
            .arg(kit),
    );
    for file in fs::read_dir(packages).unwrap() {
        let file = file.unwrap();
        fs::copy(
            file.path(),
            prefix.join("core-packages").join(file.file_name()),
        )
        .unwrap();
    }
    let hirsel = prefix.join("hirsel");
    let command = |verb: &str| {
        let mut child = Command::new(&hirsel);
        child
            .arg(verb)
            .current_dir(law.path("app"))
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", law.path("run"));
        child
    };
    fs::create_dir(law.path("run")).unwrap();
    checked(
        command("new")
            .args(["app", "--place"])
            .current_dir(law.dir.path()),
    );
    checked(command("check").arg("--locked"));
    checked(command("test").args(["--test-timeout", "300"]));
    checked(command("sdk").args(["ts", ".", "--output", ".bindings"]));

    let node = workspace
        .join(std::env::var_os("HIRSEL_PLACE_TEST_NODE").unwrap())
        .canonicalize()
        .unwrap();
    let typescript = workspace
        .join(std::env::var_os("HIRSEL_PLACE_TEST_TYPESCRIPT").unwrap())
        .canonicalize()
        .unwrap();
    checked(
        Command::new("tar")
            .arg("-xf")
            .arg(typescript)
            .arg("-C")
            .arg(law.dir.path()),
    );
    let client = workspace.join("sdk/client");
    let vendored = law.path("app/node_modules/@hirsel/client");
    fs::create_dir_all(&vendored).unwrap();
    fs::copy(client.join("package.json"), vendored.join("package.json")).unwrap();
    let dist = vendored.join("dist");
    let tsc = law.path("package/bin/tsc");
    checked(
        Command::new(&node)
            .arg(&tsc)
            .args([
                "--strict",
                "--skipLibCheck",
                "--module",
                "NodeNext",
                "--target",
                "ES2022",
                "--declaration",
                "--outDir",
            ])
            .arg(&dist)
            .args([
                client.join("live.ts"),
                client.join("memory.ts"),
                client.join("signals.ts"),
            ]),
    );
    fs::copy(
        client.join("http-subscribe.js"),
        dist.join("http-subscribe.js"),
    )
    .unwrap();
    fs::copy(
        client.join("http-subscribe.d.ts"),
        dist.join("http-subscribe.d.ts"),
    )
    .unwrap();
    fs::create_dir_all(dist.join("protocol")).unwrap();
    for artifact in fs::read_dir(client.join("protocol")).unwrap() {
        let artifact = artifact.unwrap();
        fs::copy(
            artifact.path(),
            dist.join("protocol").join(artifact.file_name()),
        )
        .unwrap();
    }
    checked(
        Command::new(&node)
            .arg(law.path("package/bin/tsc"))
            .args(["-p", "tsconfig.json"])
            .current_dir(law.path("app")),
    );

    checked(
        Command::new(&node)
            .arg("web-sdk.mjs")
            .current_dir(law.path("app")),
    );

    let output = law.path("dev.stdout");
    let error = law.path("dev.stderr");
    let starting = Instant::now();
    let mut dev = Dev {
        child: command("dev")
            .args(["--listen", "127.0.0.1:0", "--link", "127.0.0.1:0"])
            .stdout(File::create(&output).unwrap())
            .stderr(File::create(&error).unwrap())
            .spawn()
            .unwrap(),
        output,
        error,
    };
    let prefix = "hirsel dev listening on ";
    dev.wait_for(prefix);
    dev.wait_for("hirsel dev link listening on ");
    eprintln!(
        "first dev serving took {:.3}s",
        starting.elapsed().as_secs_f64()
    );
    let output = fs::read_to_string(&dev.output).unwrap();
    let address = output
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap();
    let link_prefix = "hirsel dev link listening on ";
    let link = output
        .lines()
        .find_map(|line| line.strip_prefix(link_prefix))
        .unwrap();
    law.write(
        "app/exercise.mjs",
        include_str!("../../testdata/place_starter.mjs"),
    );
    checked(
        Command::new(node)
            .args([
                "--experimental-vm-modules",
                "--test",
                "--test-timeout=300000",
            ])
            .arg("exercise.mjs")
            .env("HIRSEL_PLACE_URL", format!("http://{address}"))
            .env("HIRSEL_PLACE_LINK_URL", format!("http://{link}"))
            .env("HIRSEL_BIN", &hirsel)
            .env("XDG_RUNTIME_DIR", law.path("run"))
            .current_dir(law.path("app")),
    );
    dev.stop();
}
