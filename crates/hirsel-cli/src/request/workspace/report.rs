use crate::test_output::Listing;
use serde_json::json;
use std::io;

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Skip {
    NotSelected,
    NoTestSuite,
    NoMatchingTests,
}

impl Skip {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::NotSelected => "no --exact selector names this member",
            Self::NoTestSuite => "no test suite",
            Self::NoMatchingTests => "no matching test instances",
        }
    }
}

pub(super) enum MemberResult {
    Exit(i32),
    Ran(i32, serde_json::Value),
    Listed(Listing),
    Skipped(Skip),
}

impl MemberResult {
    pub(super) fn code(&self) -> i32 {
        match self {
            Self::Exit(code) | Self::Ran(code, _) => *code,
            Self::Listed(_) | Self::Skipped(_) => 0,
        }
    }
}

pub(super) fn print_listing<'a>(
    rows: impl Iterator<Item = (&'a str, &'a MemberResult)>,
    json: bool,
    exit_code: i32,
) -> io::Result<()> {
    if json {
        let mut diagnostics = Vec::new();
        let members: Vec<_> = rows
            .map(|(member, result)| match result {
                MemberResult::Listed(listing) => {
                    let tests: Vec<_> = listing.rows().collect();
                    json!({"member": member, "status": "listed", "tests": tests})
                }
                MemberResult::Skipped(reason) => {
                    json!({"member": member, "status": "skipped", "reason": reason, "tests": []})
                }
                MemberResult::Exit(code) => {
                    if *code != 0 {
                        diagnostics.push(hirsel_envelope::Diagnostic::error(
                            hirsel_envelope::DiagnosticKind::Runtime,
                            hirsel_envelope::RefusalCode::TestFailed,
                            format!("workspace member {member} listing failed (exit {code})"),
                        ));
                    }
                    json!({"member": member, "status": "failed", "exit_code": code, "tests": []})
                }
                MemberResult::Ran(..) => unreachable!("a listing runs no tests"),
            })
            .collect();
        let mut env = hirsel_envelope::Envelope::ok(
            "test",
            hirsel_envelope::ContractMode::Read,
            Some(json!({"mode": "list", "members": members})),
        );
        if exit_code == 0 {
            env.outcome = hirsel_envelope::Outcome::new("Listed", hirsel_envelope::Effect::None);
        } else {
            env.fail_with_exit(
                exit_code,
                hirsel_envelope::Refusal::new(
                    hirsel_envelope::RefusalCode::TestFailed,
                    hirsel_envelope::ExitClass::from_exit(exit_code),
                    "workspace test listing failed",
                    hirsel_envelope::RetryPolicy::None,
                    None,
                ),
                diagnostics,
            );
        }
        return crate::test_output::emit_test_envelope(env);
    }
    for (member, result) in rows {
        println!("== {member}");
        match result {
            MemberResult::Listed(listing) => listing.print(false)?,
            MemberResult::Skipped(reason) => println!("skipped: {}", reason.message()),
            MemberResult::Exit(code) => println!("listing failed (exit {code})"),
            MemberResult::Ran(..) => unreachable!("a listing runs no tests"),
        }
    }
    Ok(())
}

pub(super) fn print_run<'a>(
    rows: impl Iterator<Item = (&'a str, MemberResult)>,
    exit_code: i32,
) -> io::Result<()> {
    let mut diagnostics = Vec::new();
    let members: Vec<_> = rows
        .map(|(member, result)| match result {
            MemberResult::Ran(code, mut report) => {
                if let Some(tests) = report["tests"].as_array() {
                    diagnostics.extend(hirsel_test_runner::test_run::diagnostics_from_rows(tests));
                }
                if code != 0 && report["tests"].as_array().is_none_or(|t| t.is_empty()) {
                    diagnostics.push(hirsel_envelope::Diagnostic::error(
                        hirsel_envelope::DiagnosticKind::Runtime,
                        if code == 2 {
                            hirsel_envelope::RefusalCode::NoTests
                        } else {
                            hirsel_envelope::RefusalCode::TestFailed
                        },
                        format!("workspace member {member} failed (exit {code})"),
                    ));
                }
                report["member"] = member.into();
                report["status"] = if code == 0 { "passed" } else { "failed" }.into();
                report["exit_code"] = code.into();
                report
            }
            MemberResult::Skipped(reason) => {
                json!({"member": member, "status": "skipped", "reason": reason, "tests": []})
            }
            MemberResult::Exit(code) => {
                if code != 0 {
                    diagnostics.push(hirsel_envelope::Diagnostic::error(
                        hirsel_envelope::DiagnosticKind::Runtime,
                        hirsel_envelope::RefusalCode::TestFailed,
                        format!("workspace member {member} failed (exit {code})"),
                    ));
                }
                json!({"member": member, "status": "failed", "exit_code": code, "tests": []})
            }
            MemberResult::Listed(_) => unreachable!("a run returns verdicts"),
        })
        .collect();
    let passed = exit_code == 0;
    let mut report = json!({"mode": "run", "passed": passed});
    report["members"] = members.into();
    let mut env =
        hirsel_envelope::Envelope::ok("test", hirsel_envelope::ContractMode::Execute, Some(report));
    if passed {
        env.outcome = hirsel_envelope::Outcome::new("Passed", hirsel_envelope::Effect::None);
    } else {
        let code = if exit_code == 2 {
            hirsel_envelope::RefusalCode::NoTests
        } else {
            hirsel_envelope::RefusalCode::TestFailed
        };
        env.fail_with_exit(
            exit_code,
            hirsel_envelope::Refusal::new(
                code,
                hirsel_envelope::ExitClass::from_exit(exit_code),
                "one or more workspace members failed tests",
                hirsel_envelope::RetryPolicy::None,
                None,
            ),
            diagnostics,
        );
    }
    crate::test_output::emit_test_envelope(env)
}
