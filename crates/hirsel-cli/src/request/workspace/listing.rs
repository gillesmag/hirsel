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
    fn message(self) -> &'static str {
        match self {
            Self::NotSelected => "no --exact selector names this member",
            Self::NoTestSuite => "no test suite",
            Self::NoMatchingTests => "no matching test instances",
        }
    }
}

pub(super) enum MemberResult {
    Exit(i32),
    Listed(Listing),
    Skipped(Skip),
}

impl MemberResult {
    pub(super) fn code(&self) -> i32 {
        match self {
            Self::Exit(code) => *code,
            Self::Listed(_) | Self::Skipped(_) => 0,
        }
    }
}

pub(super) fn print<'a>(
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
        }
    }
    Ok(())
}
