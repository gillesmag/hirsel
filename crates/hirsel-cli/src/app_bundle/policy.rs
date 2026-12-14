//! Write an `exec_v1.Policy` whose profiles name installed helpers (EXEC-2).
use hirsel_config_schema::exec_v1::{Arg, EnvValue, Profile};
use hirsel_data::quote;
use std::collections::BTreeMap;
use std::fmt::Write;

/// One installed profile: the source profile's launch constraints with the image, its pin
/// and its cwd labels replaced by install-root-relative values.
pub struct Installed<'a> {
    pub name: &'a str,
    pub source: &'a Profile,
    pub image: String,
    pub sha256: String,
}

/// The policy text. Every source cwd label names the installation root: a source label's
/// absolute host directory never travels with the installation.
pub fn render(
    target: &str,
    files: &BTreeMap<String, String>,
    profiles: &[Installed<'_>],
) -> String {
    let mut out = String::from("exec_v1.Policy(\n    install: Some(Install(target: ");
    out.push_str(&quote(target));
    out.push_str(", files: [\n");
    for (path, sha256) in files {
        let _ = writeln!(out, "        ({}, {}),", quote(path), quote(sha256));
    }
    out.push_str("    ])),\n    profiles: [\n");
    for p in profiles {
        let _ = write!(
            out,
            "        ({}, Profile(image: {}, sha256: {}, argv0: {}, args: [",
            quote(p.name),
            quote(&p.image),
            quote(&p.sha256),
            quote(&p.source.argv0)
        );
        for (i, form) in p.source.args.iter().enumerate() {
            out.push_str(if i == 0 { "[" } else { ", [" });
            for (j, arg) in form.iter().enumerate() {
                if j != 0 {
                    out.push_str(", ");
                }
                match arg {
                    Arg::Lit(text) => {
                        let _ = write!(out, "Lit({})", quote(text));
                    }
                    Arg::Any => out.push_str("Any"),
                    Arg::Rest => out.push_str("Rest"),
                }
            }
            out.push(']');
        }
        out.push_str("], env: [");
        for (i, (key, value)) in p.source.env.iter().enumerate() {
            if i != 0 {
                out.push_str(", ");
            }
            match value {
                EnvValue::Fixed(text) => {
                    let _ = write!(out, "({}, Fixed({}))", quote(key), quote(text));
                }
                EnvValue::Caller => {
                    let _ = write!(out, "({}, Caller)", quote(key));
                }
            }
        }
        out.push_str("], dirs: [");
        for (i, (label, _)) in p.source.dirs.iter().enumerate() {
            if i != 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "({}, \".\")", quote(label));
        }
        let _ = writeln!(
            out,
            "], terminal: {}, installed: true)),",
            p.source.terminal
        );
    }
    out.push_str("    ],\n)\n");
    out
}
