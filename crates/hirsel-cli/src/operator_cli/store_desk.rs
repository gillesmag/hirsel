//! `store inspect`, `stats`, `rows`, `diff` and `export` (STORE-SPEC §15.9). A Directory SOURCE at
//! `latest` is read by the `store_desk` helper through a read-only descriptor, a Bucket Place
//! SOURCE (`@place.json`, serving or retired) through the §15.3 Replay mount inside `bucket_tool`,
//! and `group:NAME[@INCARNATION]` through the group's host (`store_served`), which has only
//! `latest`. `dev[:DIR]` reads the live dev Place and its in-memory dev timeline window.
use super::{helper_output, pitr::selector, store_process, store_served};
#[path = "store_export.rs"]
mod export;
use export::{Export, ExportOptions, Sink};
use hirsel_cli_args::{Request, StoreOption as O};
use std::{
    fs::{File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

type Error = Box<dyn std::error::Error>;

/// A selector as the three operands the helpers take. For `dev` sources, `version:V` is
/// accepted as shorthand for `version:0,V`.
fn operands(text: &str, dev_shorthand: bool) -> Result<[String; 3], Error> {
    if dev_shorthand
        && let Some(value) = text.strip_prefix("version:")
        && !value.contains(',')
        && let Ok(v) = value.parse::<u64>()
    {
        return Ok(["version".to_owned(), "0".to_owned(), v.to_string()]);
    }
    let mut words = selector(text)
        .map_err(|_| {
            format!(
                "selector `{text}`: expected latest, version:BRANCH,V, at:BRANCH,MS or boundary:TOKEN, where MS is milliseconds or an RFC 3339 instant no finer than a millisecond"
            )
        })?
        .into_iter();
    let mut next = || words.next().unwrap_or_else(|| "-".to_owned());
    Ok([next(), next(), next()])
}

fn dev_boundary(
    words: &[String; 3],
    misuse: impl Fn() -> Error,
) -> Result<Option<crate::launcher::session::DeskBoundary>, Error> {
    use crate::launcher::session::DeskBoundary;
    Ok(match words[0].as_str() {
        "latest" => Some(DeskBoundary::Latest),
        "version" => Some(DeskBoundary::Version(
            words[1].parse().map_err(|_| misuse())?,
            words[2].parse().map_err(|_| misuse())?,
        )),
        "at" => Some(DeskBoundary::At(
            words[1].parse().map_err(|_| misuse())?,
            words[2].parse().map_err(|_| misuse())?,
        )),
        _ => None,
    })
}

pub(crate) fn run(invocation: Request<O>) -> Result<i32, Error> {
    let verb = invocation.command.name.trim_start_matches("store ");
    let usage = match verb {
        "rows" => {
            "store rows SOURCE COLLECTION [--state DIR | --context NAME] [--at SELECTOR] [--key KEY] [--lo KEY] [--hi KEY] [--limit N] [--json]"
        }
        "inspect" => {
            "store inspect SOURCE [--state DIR | --context NAME] [--at SELECTOR] [--schema]"
        }
        "diff" => {
            "store diff SOURCE (--from SELECTOR --to SELECTOR | --last) [COLLECTION] [--kind added|removed|changed] [--explain] [--json]"
        }
        "export" => {
            "store export SOURCE [COLLECTION…] [--state DIR | --context NAME] [--at SELECTOR] --format jsonl|csv|parquet --out DIR [--since MANIFEST] [--json]"
        }
        _ => "store stats SOURCE [--state DIR | --context NAME] [--at SELECTOR] [--memory BYTES]",
    };
    let misuse = || -> Error { format!("usage: hirsel {usage}").into() };
    let collection = match (verb, &invocation.arguments[..]) {
        ("rows", [collection]) => Some(collection.clone()),
        ("diff", [collection]) => Some(collection.clone()),
        ("diff" | "inspect" | "stats", []) => None,
        ("export", _) => None,
        _ => return Err(misuse()),
    };
    let (mut at, mut from, mut to, mut last) = (None, None, None, false);
    let (mut kind, mut explain) = (None, false);
    let name = invocation.command.name;
    let json = invocation.options.contains(&O::Json);
    let (mut state, mut context) = (None, None);
    let mut export_options = ExportOptions::default();
    let mut flags: Vec<String> = Vec::new();
    let mut memory = None;
    for option in invocation.options {
        let (flag, value) = match option {
            O::DeskAt(text) => {
                at = Some(text);
                continue;
            }
            O::DeskFrom(text) => {
                from = Some(text);
                continue;
            }
            O::DeskTo(text) => {
                to = Some(text);
                continue;
            }
            O::DeskLast => {
                last = true;
                continue;
            }
            O::DeskKind(text) => {
                kind = Some(text);
                continue;
            }
            O::DeskExplain => {
                explain = true;
                continue;
            }
            O::Json if matches!(verb, "diff" | "export") => continue,
            O::DeskFormat(format) => {
                export_options.format = Some(format);
                continue;
            }
            O::DeskOut(path) => {
                export_options.out = Some(path);
                continue;
            }
            O::DeskSince(path) => {
                export_options.since = Some(path);
                continue;
            }
            O::HostState(dir) => {
                state = Some(PathBuf::from(dir));
                continue;
            }
            O::Context(name) => {
                context = Some(name);
                continue;
            }
            O::DeskMemory(bytes) => {
                memory = Some(bytes);
                continue;
            }
            O::DeskKey(key) => ("--key", Some(key)),
            O::DeskLo(key) => ("--lo", Some(key)),
            O::DeskHi(key) => ("--hi", Some(key)),
            O::DeskLimit(n) => ("--limit", Some(n)),
            O::DeskSchema => ("--schema", None),
            O::Json => ("--json", None),
            _ => return Err(misuse()),
        };
        flags.push(flag.to_owned());
        flags.extend(value);
    }
    let Some(source) = invocation.positional.as_deref() else {
        return Err(misuse());
    };
    let is_dev = source == "dev" || source.starts_with("dev:");
    let export = if verb == "export" {
        Some(Export::new(export_options, invocation.arguments, json)?)
    } else {
        None
    };
    let incremental = export.as_ref().is_some_and(Export::incremental);
    if last && (verb != "diff" || !is_dev || from.is_some() || to.is_some()) {
        return Err(misuse());
    }
    let selectors = if verb == "diff" {
        if last {
            Vec::new()
        } else {
            let (Some(from), Some(to)) = (from, to) else {
                return Err(misuse());
            };
            vec![operands(&from, is_dev)?, operands(&to, is_dev)?]
        }
    } else {
        vec![operands(at.as_deref().unwrap_or("latest"), is_dev)?]
    };
    if let Some(kind) = &kind
        && !matches!(kind.as_str(), "added" | "removed" | "changed")
    {
        return Err(misuse());
    }
    // `--memory` funds the helper's own capture of a directory at latest, and nothing else.
    if memory.is_some()
        && (is_dev
            || source.starts_with("group:")
            || source.starts_with('@')
            || selectors[0][0] != "latest")
    {
        return Err(misuse());
    }
    // The operands after the selectors, the same for either helper.
    let mut tail: Vec<String> = Vec::new();
    if verb == "diff" {
        tail.push(collection.unwrap_or_else(|| "-".to_owned()));
        tail.push(kind.unwrap_or_else(|| "-".to_owned()));
        tail.push(u8::from(explain).to_string());
        tail.push(u8::from(json).to_string());
    } else if let Some(export) = &export {
        tail.extend(export.operands());
    } else {
        tail.extend(collection);
        tail.extend(flags);
    }
    if is_dev {
        if state.is_some() || context.is_some() {
            return Err(misuse());
        }
        let dir = source
            .strip_prefix("dev:")
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        let target = if verb == "diff" {
            if last {
                crate::launcher::session::DeskTarget::DiffLast
            } else {
                let (Some(from_b), Some(to_b)) = (
                    dev_boundary(&selectors[0], misuse)?,
                    dev_boundary(&selectors[1], misuse)?,
                ) else {
                    return no_window(json);
                };
                crate::launcher::session::DeskTarget::Diff(from_b, to_b)
            }
        } else {
            match selectors[0][0].as_str() {
                "latest" => crate::launcher::session::DeskTarget::Latest,
                "version" => crate::launcher::session::DeskTarget::Version(
                    selectors[0][1].parse().map_err(|_| misuse())?,
                    selectors[0][2].parse().map_err(|_| misuse())?,
                ),
                "at" => crate::launcher::session::DeskTarget::At(
                    selectors[0][1].parse().map_err(|_| misuse())?,
                    selectors[0][2].parse().map_err(|_| misuse())?,
                ),
                _ => {
                    return no_window(json);
                }
            }
        };
        let mut argv = vec![format!("served-{verb}")];
        argv.extend(tail);
        return served(name, json, export, |err, output| {
            store_served::run_dev(dir, target, &argv, err, output)
        });
    }
    if let Some(written) = source.strip_prefix("group:") {
        // A served source has no history window and no second boundary.
        if verb == "diff" {
            return Err(misuse());
        }
        if selectors[0][0] != "latest" || incremental {
            return no_window(json);
        }
        let mut argv = vec![format!("served-{verb}")];
        argv.extend(tail);
        return served(name, json, export, |err, output| {
            store_served::run_with_output(
                written,
                state.as_deref(),
                context.as_deref(),
                &argv,
                err,
                output,
            )
        });
    }
    if state.is_some() || context.is_some() {
        return Err(misuse());
    }
    if let Some(place_path) = source.strip_prefix('@') {
        let place_path = std::path::absolute(place_path)?;
        let place = super::bucket::PlaceSourceProfile::read(&place_path)?;
        let tmp = tempfile::tempdir()?;
        let dummy = open_dir(tmp.path().to_str().ok_or("invalid temporary directory")?)?;
        let mut command = store_process::command("bucket_tool", &dummy, &dummy)?;
        let reader = place.configure(&mut command)?;
        let rights = store_process::attach_rights(
            &mut command,
            store_process::BUCKET_TOOL_RIGHTS,
            vec![reader],
        )?;
        command.arg(format!("desk-{verb}"));
        for words in &selectors {
            command.args(words);
        }
        command.args(&tail);
        return local(name, json, command, Some(rights), export);
    }
    let latest = selectors.iter().all(|words| words[0] == "latest");
    if latest && !incremental {
        let dir = open_dir(source)?;
        // Only the helper's own capture takes a budget: `stats --memory BYTES`.
        if let Some(bytes) = memory {
            tail = vec!["--memory".to_owned(), bytes];
        }
        let mut command = store_process::desk_command(&dir)?;
        command.arg(verb).args(&tail);
        return local(name, json, command, None, export);
    }
    no_window(json)
}

fn no_window(json: bool) -> Result<i32, Error> {
    if json {
        return Err(Box::new(helper_output::refusal(1, "NoWindow")));
    }
    eprintln!("hirsel store: refused: NoWindow");
    Ok(1)
}

fn local(
    name: &'static str,
    json: bool,
    mut command: std::process::Command,
    rights: Option<store_process::SecretPipe>,
    export: Option<Export>,
) -> Result<i32, Error> {
    let mut errors = json.then(tempfile::tempfile).transpose()?;
    if let Some(file) = &errors {
        command.stderr(file.try_clone()?);
    }
    if let Some(export) = export {
        let status = export::run_helper(command, rights, export)?;
        if let Some(file) = &mut errors {
            helper_output::store_exit(status, file)?;
        }
        return Ok(status);
    }
    if let Some(file) = &mut errors {
        let mut output = tempfile::tempfile()?;
        command.stdout(output.try_clone()?);
        let exit = store_process::spawn_with_rights(command, rights)?
            .wait()?
            .code()
            .unwrap_or(1);
        helper_output::store_exit(exit, file)?;
        return Ok(helper_output::store_page(name, &mut output)?);
    }
    Ok(store_process::spawn_with_rights(command, rights)?
        .wait()?
        .code()
        .unwrap_or(1))
}

type RecordSink<'a> = dyn FnMut(u8, &[u8]) -> Result<(), Error> + 'a;

fn served(
    name: &'static str,
    json: bool,
    export: Option<Export>,
    run: impl FnOnce(Option<&File>, &mut RecordSink<'_>) -> Result<i32, Error>,
) -> Result<i32, Error> {
    let mut errors = json.then(tempfile::tempfile).transpose()?;
    if let Some(export) = export {
        let mut sink = Sink::new(export)?;
        let status = run(errors.as_ref(), &mut |tag, body| sink.record(tag, body))?;
        if let Some(file) = &mut errors {
            helper_output::store_exit(status, file)?;
        }
        return sink.finish(status);
    }
    if let Some(file) = &mut errors {
        let mut output = tempfile::tempfile()?;
        let status = run(Some(file), &mut |tag, body| {
            store_served::write_text(tag, body, &mut output)
        })?;
        helper_output::store_exit(status, file)?;
        return Ok(helper_output::store_page(name, &mut output)?);
    }
    run(None, &mut |tag, body| {
        store_served::write_text(tag, body, &mut hirsel_guard::output::stdout())
    })
}

fn open_dir(path: &str) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(path)
}
