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
) -> io::Result<()> {
    if json {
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
                    json!({"member": member, "status": "failed", "exit_code": code, "tests": []})
                }
                MemberResult::Ran(..) => unreachable!("a listing runs no tests"),
            })
            .collect();
        return hirsel_core_driver::meter::law_report::finish(
            &json!({"mode": "list", "members": members}),
        );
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
    passed: bool,
) -> io::Result<()> {
    let members: Vec<_> = rows
        .map(|(member, result)| match result {
            MemberResult::Ran(code, mut report) => {
                report["member"] = member.into();
                report["status"] = if code == 0 { "passed" } else { "failed" }.into();
                report["exit_code"] = code.into();
                report
            }
            MemberResult::Skipped(reason) => {
                json!({"member": member, "status": "skipped", "reason": reason, "tests": []})
            }
            MemberResult::Exit(code) => {
                json!({"member": member, "status": "failed", "exit_code": code, "tests": []})
            }
            MemberResult::Listed(_) => unreachable!("a run returns verdicts"),
        })
        .collect();
    let mut report = json!({"mode": "run", "passed": passed});
    report["members"] = members.into();
    hirsel_core_driver::meter::law_report::finish(&report)
}
