pub(crate) use hirsel_cli_launcher::host::wsl_storage::*;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use crate::cli_tools::{Scaffold, new_package};
    #[test]
    fn wsl_scaffold_warns_once_and_refuses_place_without_writes() {
        use std::{fs, os::unix::fs::symlink};

        let temp = tempfile::tempdir().unwrap();
        let windows = temp.path().join("Windows drive");
        let alias = temp.path().join("alias");
        fs::create_dir(&windows).unwrap();
        symlink(&windows, &alias).unwrap();
        let nested = alias.join("nested").join("notes");
        super::with_test_mount(super::test_windows_drive, || {
            for path in [&nested, &alias] {
                let error = new_package(path.to_str().unwrap(), Scaffold::Place).unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
                assert_eq!(
                    error.to_string(),
                    format!(
                        "Cannot create a Place at {} on a Windows-backed WSL mount (9p). Create it under ~/src on the distro filesystem.",
                        path.display()
                    )
                );
                assert!(fs::read_dir(&windows).unwrap().next().is_none());
            }

            let (created, output) = hirsel_guard::output::capture(|| {
                new_package(nested.to_str().unwrap(), Scaffold::Application)
            });
            created.unwrap().unwrap();
            let warning = std::str::from_utf8(&output.err).unwrap();
            assert_eq!(
                warning,
                format!(
                    "warning: {} is on a Windows-backed WSL mount (9p). Use ~/src on the distro filesystem for Hirsel projects.\n",
                    nested.display()
                )
            );
            assert!(nested.join("hirsel.hcfg").is_file());
            assert!(nested.join("hirsel.lock").is_file());
            assert!(nested.join("main.hirsel").is_file());
            assert!(!nested.join(".dev-issuer.jwk").exists());
        });

        let native = temp.path().join("native");
        fs::create_dir(&native).unwrap();
        let native_alias = temp.path().join("native-alias");
        symlink(&native, &native_alias).unwrap();
        let (created, output) = hirsel_guard::output::capture(|| {
            new_package(native_alias.to_str().unwrap(), Scaffold::Place)
        });
        created.unwrap().unwrap();
        assert!(output.err.is_empty());
        assert!(native.join(".dev-issuer.jwk").is_file());
    }
}
