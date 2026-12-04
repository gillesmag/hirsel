//! Internal formatter entry used by the formatting gate; the user CLI lives in the driver.
hirsel_guard::install!();
use format_audit::Audit;
use hirsel_core_syntax as syntax;
use hirsel_core_syntax::{
    FormatAction, ParseMode, Symbols, format_paths, format_verified, parse_bytes,
};
use std::{io::Write, path::PathBuf, process::ExitCode};

mod format_audit;
mod format_oracle;

enum Action {
    Format(FormatAction),
    Audit(Audit),
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut paths = vec![];
    let mut action = None;
    let mut mode = None;
    const USAGE: &str = "usage: hirsel-core-syntax [--check|--write|--audit|--audit-original|--audit-rendered] [--foreign|--signatures|--source|--data] FILE...";

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--foreign" | "--signatures" | "--source" | "--data" => {
                let selected = match arg.as_str() {
                    "--foreign" => ParseMode::Foreign,
                    "--signatures" => ParseMode::Signatures,
                    "--source" => ParseMode::Source,
                    _ => ParseMode::Data,
                };
                if mode
                    .replace(selected)
                    .is_some_and(|previous| previous != selected)
                {
                    return Err("choose one parse mode".into());
                }
            }
            "--check" | "--write" | "--audit" | "--audit-original" | "--audit-rendered" => {
                let selected = match arg.as_str() {
                    "--check" => Action::Format(FormatAction::Check),
                    "--write" => Action::Format(FormatAction::Write),
                    "--audit-original" => Action::Audit(Audit::Original),
                    "--audit-rendered" => Action::Audit(Audit::Rendered),
                    _ => Action::Audit(Audit::Format),
                };
                if action.replace(selected).is_some() {
                    return Err("choose one formatter action".into());
                }
            }
            _ if arg.starts_with('-') => return Err(format!("unknown argument {arg}").into()),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.is_empty() || action.is_none() && paths.len() != 1 {
        return Err(USAGE.into());
    }
    let mode = mode.unwrap_or(ParseMode::Source);
    if let Some(Action::Audit(audit)) = action {
        format_audit::audit(mode, &paths, audit)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(Action::Format(action)) = action {
        let report = format_paths(
            &paths.into_iter().map(|p| (p, mode)).collect::<Vec<_>>(),
            action,
        )?;
        for path in &report.differing {
            println!("{}", path.display());
        }
        for refusal in &report.refused {
            let bytes = std::fs::read(&refusal.path)?;
            for d in &refusal.diagnostics {
                let (line, column) = position(&bytes, d.primary.start as usize);
                eprintln!(
                    "{}:{line}:{column}: {} {}",
                    refusal.path.display(),
                    d.rule,
                    d.message
                );
            }
            if let Some(r) = &refusal.resource_refusal {
                eprintln!(
                    "{}: incomplete compiler outcome: {r}",
                    refusal.path.display()
                );
            }
        }
        return Ok(
            if !report.refused.is_empty()
                || action == FormatAction::Check && !report.differing.is_empty()
            {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            },
        );
    }
    let path = &paths[0];
    let bytes = std::fs::read(path)?;
    let mut symbols = Symbols::default();
    let parsed = parse_bytes(&bytes, mode, &mut symbols);
    let Some(text) = format_verified(&parsed, mode, &mut symbols)? else {
        for d in &parsed.diagnostics {
            let (line, column) = position(&bytes, d.primary.start as usize);
            eprintln!(
                "{}:{line}:{column}: {} {}",
                path.display(),
                d.rule,
                d.message
            );
        }
        if let Some(r) = parsed.resource_refusal {
            eprintln!("{}: incomplete compiler outcome: {r}", path.display());
        }
        return Ok(ExitCode::FAILURE);
    };
    std::io::stdout().lock().write_all(text.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}
fn position(bytes: &[u8], offset: usize) -> (usize, usize) {
    let prefix = &bytes[..offset.min(bytes.len())];
    let line = prefix.iter().filter(|&&b| b == b'\n').count() + 1;
    let start = prefix
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    (
        line,
        String::from_utf8_lossy(&prefix[start..]).chars().count() + 1,
    )
}
