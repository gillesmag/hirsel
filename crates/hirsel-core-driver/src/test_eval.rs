//! `hirsel test --backend eval`: a test run by the CoreIR evaluator in this
//! process, reported as a native run reports it (PROG-3's outcome table), so a
//! test that passes on one engine and fails on another is told apart by its rows
//! alone (`docs/spec/cli.md`, "Test engines").
use crate::{CheckProduct, NativeOptions, NativeStop};
use hirsel_core_eval::{Nans, Outcome};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::Identity;
use hirsel_core_layout::{Layout, case_of};

/// What an evaluated test ended with: its PROG-3 status, streams, timeout
/// flag, execution wall time (excluding check and lowering), and typed outcome
/// record.
pub struct Evaluated {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub wall_time: std::time::Duration,
    pub outcome_record: Option<Vec<u8>>,
}

/// The capability parameters an evaluated test may take: each is handle 0 of a
/// fresh model world, whose clock starts at 0 and advances by one per read and
/// whose Random is seeded by the test's definition path (`docs/spec/cli.md`,
/// "Test engines"). `core/tools/runner_rest.py` `EVALUATOR_GRANTS` keeps the
/// Runner Front's evaluator labels to the tests this table admits.
const MODEL_GRANTS: [(&str, &str); 3] = [
    ("core@1/core/Clock", "Clock"),
    ("core@1/core/Random", "Random"),
    ("core@1/core/Tasks", "Tasks"),
];

impl CheckProduct {
    /// Run `test` on the evaluator with `options`' root limit, instance limit
    /// and grants. A parameter the model world has no capability for, or one
    /// `options` does not grant, stops the run before it starts. `timeout`
    /// bounds execution wall-clock time only, excluding check and lowering.
    pub fn evaluate_test(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        timeout: Option<std::time::Duration>,
    ) -> Result<Evaluated, NativeStop> {
        let stop = |reason: &dyn std::fmt::Display| NativeStop::Entry(reason.to_string());
        let decl = self.entry_decl(test)?;
        for parameter in &decl.parameters {
            let Some((_, grant)) = MODEL_GRANTS.iter().find(|(ty, _)| *ty == parameter.ty) else {
                let [names @ .., last] = MODEL_GRANTS.map(|(_, grant)| grant);
                return Err(stop(&format_args!(
                    "the evaluator runs tests that take only {} and {last}; `{}` is a {}",
                    names.join(", "),
                    parameter.name,
                    parameter.ty
                )));
            };
            let kind = hirsel_pkg::grant::kind(grant).expect("a model grant is a grant kind");
            if options.grant_mask & (1 << kind) == 0 {
                return Err(stop(&format_args!("not granted: `{}`", parameter.name)));
            }
        }
        let root = Identity::plain(test.clone());
        let units = self
            .units([root.clone()], options.instance_limit)
            .map_err(|e| stop(&format_args!("{e:?}")))?;
        let mut revisions: hirsel_core_eval::Revisions = units
            .revisions()
            .ok_or_else(|| stop(&"a records-free walk retains every reached unit"))?
            .into_iter()
            .map(|(identity, revision)| (identity.digest(), revision))
            .collect();
        if let Some(revision) = units.revision(&root) {
            revisions.insert(root.digest(), revision);
        }
        let modules = units.modules().map_err(|e| stop(&e))?;
        let (module, function) =
            hirsel_core_materialize::join(&modules, &root).map_err(|e| stop(&e))?;
        hirsel_core_ir::wf::module(&module)
            .map_err(|e| stop(&format_args!("not well formed: {e}")))?;
        let (abi, _) =
            crate::native::bound_entry_abi(decl, test, &module, function).map_err(|e| stop(&e))?;
        let Layout::Fixed(layout) = &abi.recipe.layout else {
            return Err(stop(&"a test's Result has a fixed layout"));
        };
        let tag = layout.tag.ok_or_else(|| stop(&"a test returns a Result"))?;
        let mut destination = vec![0; layout.size as usize];
        let anchored = hirsel_core_ir::source::anchored_items(&module);
        let sources = self.native_sources(&anchored)?;
        let sites = sources.item_sites(&module.items).map_err(|e| stop(&e))?;
        let mut error_text = None;
        let signature = &module.signatures[module.functions[function.index()].signature.index()];
        let handles = vec![0; signature.params.len()];
        let started = std::time::Instant::now();
        let deadline = timeout.map(|timeout| started + timeout);
        let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            hirsel_core_eval::run_entry_with_deadline(
                &module,
                function,
                &handles,
                options.root_limit,
                Nans::Scrambled,
                Some(&mut destination),
                u64::MAX,
                &revisions,
                false,
                &sites,
                None,
                abi.error_text.as_ref().map(|show| (show, &mut error_text)),
                deadline,
            )
            .0
        }))
        .map_err(|fault| {
            let message = fault
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| fault.downcast_ref::<&str>().copied())
                .unwrap_or("a fault without a message");
            stop(&format_args!("evaluator fault: {message}"))
        })?;
        let wall_time = started.elapsed();
        if report.timed_out {
            return Ok(Evaluated {
                status: 0,
                stdout: report.stdout,
                stderr: report.stderr,
                timed_out: true,
                wall_time,
                outcome_record: None,
            });
        }
        let mut stderr = report.stderr;
        let mut outcome_record = None;
        let status = match report.outcome {
            Outcome::Returned(_) => {
                let word = |at: u64, width: usize| {
                    let mut bytes = [0; 8];
                    bytes[..width].copy_from_slice(&destination[at as usize..at as usize + width]);
                    u64::from_le_bytes(bytes)
                };
                if case_of(&tag, word(tag.offset, tag.width as usize)) == 0 {
                    0
                } else if let Some(offset) = abi.exit_offset {
                    // `Error(Exit(s))`: s when 1..=100, else 1.
                    match word(offset, 1) as i32 {
                        status @ 1..=100 => status,
                        _ => 1,
                    }
                } else {
                    if let Some(text) = error_text {
                        outcome_record = Some(hirsel_rt_kernel::outcome::encode(
                            &hirsel_rt_kernel::outcome::OutcomeRecord::MainError {
                                message: text.clone(),
                            },
                        ));
                        stderr.extend_from_slice(format!("error: {text}\n").as_bytes());
                    }
                    1
                }
            }
            Outcome::Failed(_) => {
                let positions = sources.positions();
                let mut records = Vec::with_capacity(report.heads.len());
                for ((head, site), detail) in
                    report.heads.iter().zip(&report.sites).zip(&report.details)
                {
                    let at = site
                        .and_then(|anchor| {
                            let (file, line, column) = positions
                                .position(&module.items[anchor.item.index()], anchor.start)?;
                            Some(format!("{}:{line}:{column}", file.path))
                        })
                        .unwrap_or_else(|| "0".into());
                    if let Some(record) = eval_cause_record(head, at.clone(), detail.clone()) {
                        records.push(record);
                    }
                    let line = match detail {
                        Some(detail) => format!("{head} at {at}: {detail}\n"),
                        None => format!("{head} at {at}\n"),
                    };
                    stderr.extend_from_slice(line.as_bytes());
                }
                if !records.is_empty() {
                    outcome_record = Some(hirsel_rt_kernel::outcome::encode(
                        &hirsel_rt_kernel::outcome::OutcomeRecord::CauseChain(records),
                    ));
                }
                101
            }
            // The evaluator's report already ends with `run stop: NAME`.
            Outcome::Stopped(stop) => {
                outcome_record = Some(hirsel_rt_kernel::outcome::encode(
                    &hirsel_rt_kernel::outcome::OutcomeRecord::RunStop {
                        name: stop.to_owned(),
                    },
                ));
                102
            }
        };
        Ok(Evaluated {
            status,
            stdout: report.stdout,
            stderr,
            timed_out: false,
            wall_time,
            outcome_record,
        })
    }
}

fn eval_cause_record(
    head: &str,
    site: String,
    detail: Option<String>,
) -> Option<hirsel_rt_kernel::outcome::CauseRecord> {
    use hirsel_rt_kernel::outcome::{CauseRecord, cause_kind};
    if let Some(inner) = head.strip_prefix("Fail(").and_then(|s| s.strip_suffix(')')) {
        let message = unescape_debug_string(inner).unwrap_or_else(|| inner.to_owned());
        return Some(CauseRecord {
            kind: cause_kind("Fail")?,
            site: Some(site),
            message: Some(message),
            detail,
            requested: None,
            available: None,
            root_limit: None,
        });
    }
    if let Some(inner) = head
        .strip_prefix("Capacity(requested: ")
        .and_then(|s| s.strip_suffix(')'))
        && let Some((req, avail)) = inner.split_once(", available: ")
        && let (Ok(requested), Ok(available)) = (req.parse::<u64>(), avail.parse::<u64>())
    {
        return Some(CauseRecord {
            kind: cause_kind("Capacity")?,
            site: Some(site),
            message: None,
            detail,
            requested: Some(requested),
            available: Some(available),
            root_limit: None,
        });
    }
    Some(CauseRecord {
        kind: cause_kind(head)?,
        site: Some(site),
        message: None,
        detail,
        requested: None,
        available: None,
        root_limit: None,
    })
}

fn unescape_debug_string(text: &str) -> Option<String> {
    let mut chars = text.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return chars.next().is_none().then_some(out),
            '\\' => out.push(match chars.next()? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                '0' => '\0',
                'u' => {
                    if chars.next()? != '{' {
                        return None;
                    }
                    let mut code = 0u32;
                    loop {
                        match chars.next()? {
                            '}' => break,
                            digit => code = code * 16 + digit.to_digit(16)?,
                        }
                    }
                    char::from_u32(code)?
                }
                other => other,
            }),
            other => out.push(other),
        }
    }
    None
}
