//! XDG base directory resolver: ignores empty or relative `XDG_*` values and
//! returns `None` if `HOME` is unset, empty, or relative.
#[cfg(test)]
hirsel_guard::install!();

use std::ffi::OsString;
use std::path::PathBuf;

pub fn process_env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

fn absolute(env: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    env(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub fn home_in(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    absolute(&env, "HOME")
}

fn base(env: impl Fn(&str) -> Option<OsString>, name: &str, default: &str) -> Option<PathBuf> {
    absolute(&env, name).or_else(|| absolute(&env, "HOME").map(|home| home.join(default)))
}

pub fn config_home_in(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    base(env, "XDG_CONFIG_HOME", ".config")
}

pub fn cache_home_in(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    base(env, "XDG_CACHE_HOME", ".cache")
}

pub fn state_home_in(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    base(env, "XDG_STATE_HOME", ".local/state")
}

pub fn home() -> Option<PathBuf> {
    home_in(process_env)
}

pub fn config_home() -> Option<PathBuf> {
    config_home_in(process_env)
}

pub fn cache_home() -> Option<PathBuf> {
    cache_home_in(process_env)
}

pub fn state_home() -> Option<PathBuf> {
    state_home_in(process_env)
}

#[cfg(test)]
mod laws {
    use super::*;

    fn env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn a_base_directory_is_absolute_or_none() {
        type Resolve = fn(&dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf>;
        let cases: [(&str, &str, Resolve); 3] = [
            ("XDG_CONFIG_HOME", "/home/alice/.config", |e| {
                config_home_in(e)
            }),
            ("XDG_CACHE_HOME", "/home/alice/.cache", |e| cache_home_in(e)),
            ("XDG_STATE_HOME", "/home/alice/.local/state", |e| {
                state_home_in(e)
            }),
        ];
        for (var, default, resolve) in cases {
            for (vars, expected) in [
                (vec![(var, "/xdg"), ("HOME", "/home/alice")], Some("/xdg")),
                (vec![(var, "/xdg")], Some("/xdg")),
                (vec![("HOME", "/home/alice")], Some(default)),
                (vec![(var, ""), ("HOME", "/home/alice")], Some(default)),
                (vec![(var, "xdg"), ("HOME", "/home/alice")], Some(default)),
                (vec![(var, "./xdg"), ("HOME", "/home/alice")], Some(default)),
                (vec![(var, "xdg"), ("HOME", "home/u")], None),
                (vec![(var, "xdg"), ("HOME", "")], None),
                (vec![(var, "xdg")], None),
                (vec![], None),
            ] {
                assert_eq!(
                    resolve(&env(&vars)),
                    expected.map(PathBuf::from),
                    "{vars:?}"
                );
            }
        }
        assert_eq!(
            home_in(env(&[("HOME", "/home/alice")])),
            Some("/home/alice".into())
        );
        for home in ["", "home/u", "."] {
            assert_eq!(home_in(env(&[("HOME", home)])), None, "{home:?}");
        }
        assert_eq!(home_in(env(&[])), None);
    }
}
