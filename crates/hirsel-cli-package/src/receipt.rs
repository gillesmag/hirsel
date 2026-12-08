use crate::package_update::plan::{Plan, digest};
use hirsel_cli_args::results::{PackageEdit, PackageEditRefused};
use hirsel_cli_args::{
    Action, AddOption, DecideOption, Invocation, RemoveOption, Request, UpdateOption,
};
use hirsel_cli_output::{Envelope, Failure};
use hirsel_config_schema::host_v1 as h;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};

pub(crate) struct EditReceipt {
    envelope: Envelope,
    json: bool,
    intent: Option<Intent>,
    decision: Option<h::Decision>,
    action: Option<&'static str>,
    summary: Option<String>,
    result: Option<PackageEdit>,
    consent: Option<(Value, String)>,
}

impl EditReceipt {
    pub(crate) fn new(
        command: impl Into<std::borrow::Cow<'static, str>>,
        plan: bool,
        json: bool,
    ) -> Self {
        let mut envelope = Envelope::read(command);
        envelope.contract = if plan {
            hirsel_cli_output::ContractMode::Plan
        } else {
            hirsel_cli_output::ContractMode::Submit
        };
        Self {
            envelope,
            json,
            intent: None,
            decision: None,
            action: None,
            summary: None,
            result: None,
            consent: None,
        }
    }

    pub(crate) fn target(
        &mut self,
        workspace: &Path,
        member: Option<String>,
    ) -> Result<(), Failure> {
        let workspace = workspace
            .to_str()
            .ok_or_else(|| Failure::input("workspace", "the path must be UTF-8"))?;
        self.envelope
            .set_target(json!({"kind":"workspace", "path":workspace, "member":member}));
        self.envelope
            .set_operation(json!({"evidence":"local_only"}));
        Ok(())
    }

    pub(crate) fn describe(
        &mut self,
        change: &str,
        plan: &Plan,
        evidence: Value,
    ) -> Result<(), Failure> {
        if !self.json {
            plan.print_graph_delta();
            for held in &plan.held {
                println!("{held}");
            }
        }
        let plan = serde_json::to_value(plan).map_err(|e| Failure::input("plan", e))?;
        let intent = serde_json::to_value(&self.intent).map_err(|e| Failure::input("intent", e))?;
        let action = self.action.unwrap_or(self.envelope.command.as_ref());
        let hash = plan_digest(action, &intent, &plan);
        self.result = Some(PackageEdit {
            change: change.to_owned(),
            plan,
            plan_digest: hash,
            action: action.to_owned(),
            intent,
            committed: Vec::new(),
            pending: Vec::new(),
            evidence,
            consent: None,
        });
        self.envelope
            .set_outcome("Planned", hirsel_cli_output::Effect::None);
        Ok(())
    }

    pub(crate) fn authorize(&mut self, expansion: bool) -> Result<bool, Failure> {
        if let Some(decision) = &self.decision {
            let current = self.result.as_ref().map(|edit| edit.plan_digest.as_str());
            if current != Some(decision.plan_digest.as_str()) {
                return Err(Failure::input(
                    "plan_digest",
                    "the package plan changed; review the current plan",
                ));
            }
            if decision.verdict == h::Verdict::Refuse {
                self.envelope
                    .set_outcome("Declined", hirsel_cli_output::Effect::None);
                return Ok(false);
            }
        } else if expansion {
            self.review(true);
            return Err(Failure::decision_required(
                "reachable package authority expands",
            ));
        }
        Ok(true)
    }

    pub(crate) fn review(&mut self, expansion: bool) {
        if expansion {
            let plan_digest = self.result.as_ref().map(|edit| edit.plan_digest.clone());
            self.envelope.next.push(hirsel_cli_output::next_op_decide(
                "@RECEIPT.json",
                plan_digest,
            ));
        }
    }

    pub(crate) fn add_intent(&mut self, cwd: &Path, req: &Request<AddOption>) {
        self.envelope.rerun = Some(req.rerun());
        self.intent = Some(Intent::new(cwd, req, |option, args| match option {
            AddOption::PackagePlan | AddOption::Json => {}
            AddOption::AddAs(value) => pair(args, "--as", value),
            AddOption::AddAllow(value) => pair(args, "--allow", value),
            AddOption::AddRoot(value) => pair(args, "--root", value),
            AddOption::Setting(value) => pair(args, "--set", value),
            AddOption::PackageStore(value) => pair(args, "--package-store", value),
            AddOption::Libraries(value) => pair(args, "--libraries", value),
            AddOption::AddWorkspace => args.push("--workspace".into()),
            AddOption::Locked => args.push("--locked".into()),
            AddOption::Offline => args.push("--offline".into()),
            AddOption::Frozen => args.push("--frozen".into()),
        }));
    }

    pub(crate) fn remove_intent(&mut self, cwd: &Path, req: &Request<RemoveOption>) {
        self.envelope.rerun = Some(req.rerun());
        self.intent = Some(Intent::new(cwd, req, |option, args| match option {
            RemoveOption::PackagePlan | RemoveOption::Json => {}
            RemoveOption::Setting(value) => pair(args, "--set", value),
            RemoveOption::PackageStore(value) => pair(args, "--package-store", value),
            RemoveOption::Libraries(value) => pair(args, "--libraries", value),
            RemoveOption::Offline => args.push("--offline".into()),
        }));
    }

    pub(crate) fn update_intent(&mut self, cwd: &Path, req: &Request<UpdateOption>) {
        self.envelope.rerun = Some(req.rerun());
        self.intent = Some(Intent::new(cwd, req, |option, args| match option {
            UpdateOption::PackagePlan | UpdateOption::Json => {}
            UpdateOption::Setting(value) => pair(args, "--set", value),
            UpdateOption::PackageStore(value) => pair(args, "--package-store", value),
            UpdateOption::Libraries(value) => pair(args, "--libraries", value),
            UpdateOption::Locked => args.push("--locked".into()),
            UpdateOption::Offline => args.push("--offline".into()),
            UpdateOption::Frozen => args.push("--frozen".into()),
        }));
    }

    pub(crate) fn apply(&mut self, committed: &[PathBuf], pending: &[PathBuf]) {
        if let Some(edit) = &mut self.result {
            edit.committed = committed.to_vec();
            edit.pending = pending.to_vec();
        }
        self.envelope.set_outcome(
            if committed.is_empty() {
                "Unchanged"
            } else {
                "Applied"
            },
            if committed.is_empty() {
                hirsel_cli_output::Effect::None
            } else if pending.is_empty() {
                hirsel_cli_output::Effect::Committed
            } else {
                hirsel_cli_output::Effect::Partial
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn has_publication(&self) -> bool {
        matches!(
            self.envelope.outcome.effect,
            hirsel_cli_output::Effect::Partial | hirsel_cli_output::Effect::Committed
        )
    }

    /// The consent card of the release being added. It rides in `result.consent` on every
    /// exit, so a refused `--json` add still carries what it refused in its one object.
    pub(crate) fn consent(&mut self, consent: Value, text: String) {
        self.consent = Some((consent, text));
    }

    pub(crate) fn take_consent(&mut self) -> Option<(Value, String)> {
        self.consent.take()
    }

    pub(crate) fn restore_consent(&mut self, consent: Option<(Value, String)>) {
        if consent.is_some() {
            self.consent = consent;
        }
    }

    pub(crate) fn summary(&mut self, summary: String) {
        self.summary = Some(summary);
    }

    pub(crate) fn machine(&self) -> bool {
        self.json
    }

    pub(crate) fn finish(mut self, outcome: Result<(), Box<dyn std::error::Error>>) -> i32 {
        if let Err(error) = outcome {
            let failure = match error.downcast::<Failure>() {
                Ok(failure) => *failure,
                Err(error) => match error.downcast::<crate::package_audit::PackageCheckError>() {
                    Ok(pkg_err) => {
                        let refusal = hirsel_envelope::Refusal::new(
                            hirsel_envelope::RefusalCode::PackageCheckFailed,
                            hirsel_envelope::ExitClass::Invalid,
                            pkg_err.to_string(),
                            hirsel_envelope::RetryPolicy::None,
                            None,
                        );
                        Failure::with_diagnostics(refusal, pkg_err.diagnostics)
                    }
                    Err(error) => Failure::input("package", error),
                },
            };
            let needs_decision = failure.needs_decision();
            self.envelope.fail(failure);
            if needs_decision {
                self.envelope.outcome.kind = "AwaitDecision".into();
            }
        }
        let (consent, text) = self.consent.take().unzip();
        let consent = consent.filter(|_| self.json);
        let result = match (self.result.take(), consent) {
            (Some(edit), consent) => Some(serde_json::to_value(PackageEdit { consent, ..edit })),
            (None, Some(consent)) => Some(serde_json::to_value(PackageEditRefused { consent })),
            (None, None) => None,
        };
        if let Some(result) = result {
            self.envelope
                .set_result(result.expect("a package edit result serializes"));
        }
        if let Some(text) = text.filter(|_| !self.json) {
            print!("{text}");
        }
        if !self.json
            && self.envelope.exit != 0
            && self
                .envelope
                .error
                .as_ref()
                .is_some_and(|e| e.code == hirsel_envelope::RefusalCode::PackageCheckFailed)
        {
            for diag in &self.envelope.diagnostics {
                if let Some(rendered) = &diag.rendered {
                    eprint!("{rendered}");
                }
            }
        }
        if !self.json
            && self.envelope.exit == 2
            && self.envelope.result.is_none()
            && let Some(error) = &self.envelope.error
        {
            eprintln!("hirsel: {}", error.message);
            return self.envelope.exit;
        }
        if !self.json
            && self.envelope.exit == 0
            && self.envelope.outcome.kind != "Declined"
            && let Some(summary) = &self.summary
        {
            println!("{summary}");
        }
        self.envelope.render(self.json)
    }
}

pub fn invalid(
    command: impl Into<std::borrow::Cow<'static, str>>,
    plan: bool,
    json: bool,
    detail: String,
) -> i32 {
    let receipt = EditReceipt::new(command, plan, json);
    receipt.finish(Err(Failure::input("arguments", detail).into()))
}

fn pair(args: &mut Vec<String>, option: &str, value: &str) {
    args.extend([option.to_owned(), value.to_owned()]);
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    directory: PathBuf,
    arguments: Vec<String>,
}

impl Intent {
    fn new<T>(cwd: &Path, req: &Request<T>, option: impl Fn(&T, &mut Vec<String>)) -> Self {
        let mut arguments = vec![req.command.name.to_owned()];
        arguments.extend(req.positional.iter().chain(&req.arguments).cloned());
        for value in &req.options {
            option(value, &mut arguments);
        }
        Self {
            directory: cwd.to_path_buf(),
            arguments,
        }
    }
}

fn plan_digest(command: &str, intent: &Value, plan: &Value) -> String {
    digest(
        &serde_json::to_vec(&("hirsel.package-edit-plan.v1", command, intent, plan))
            .expect("a package edit receipt serializes"),
    )
}

#[derive(Deserialize)]
struct Saved {
    v: u8,
    result: SavedPlan,
}

#[derive(Deserialize)]
struct SavedPlan {
    action: String,
    intent: Intent,
    plan: Value,
    plan_digest: String,
}

pub fn decide(
    compiler: hirsel_core_ids::CompilerIdentity,
    req: Request<DecideOption>,
    reply: Value,
    machine: bool,
) -> i32 {
    let mut envelope = EditReceipt::new("op decide", false, machine);
    match resume(compiler, req, reply, &mut envelope) {
        Ok(()) => envelope.finish(Ok(())),
        Err(error) => envelope.finish(Err(error)),
    }
}

fn resume(
    compiler: hirsel_core_ids::CompilerIdentity,
    req: Request<DecideOption>,
    reply: Value,
    receipt: &mut EditReceipt,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut file = None;
    for option in req.options {
        match option {
            DecideOption::Json => {}
            DecideOption::DecisionFile(path) => file = Some(path),
            _ => {
                return Err(Failure::input(
                    "arguments",
                    "package decisions accept one --decision and --json",
                )
                .into());
            }
        }
    }
    let saved: Saved = serde_json::from_value(reply)?;
    let SavedPlan {
        action: command,
        intent,
        plan,
        plan_digest: hash,
    } = saved.result;
    if saved.v != hirsel_envelope::SCHEMA_VERSION {
        return Err(Failure::unsupported_version(format!(
            "expected a v{} package edit receipt",
            hirsel_envelope::SCHEMA_VERSION
        ))
        .into());
    }
    if !intent.directory.is_absolute()
        || Some(&command) != intent.arguments.first()
        || plan_digest(&command, &serde_json::to_value(&intent)?, &plan) != hash
    {
        return Err(Failure::input("operation", "invalid package edit receipt").into());
    }
    let action =
        hirsel_cli_args::parse(intent.arguments).map_err(|e| Failure::input("operation", e))?;
    let Action::Invoke(Invocation::Update(req)) = action else {
        return Err(Failure::input("operation", "expected update in the receipt").into());
    };
    let decision = match file.as_deref() {
        Some("-") => hirsel_cli_output::input::decode(io::stdin().lock())?,
        Some(path) => hirsel_cli_output::input::decode(File::open(path)?)?,
        None => {
            let mut tty = OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .map_err(|_| {
                    Failure::decision_required("supply --decision FILE or a controlling terminal")
                })?;
            writeln!(tty, "{}", serde_json::to_string_pretty(&plan)?)?;
            let verdict = hirsel_cli_output::input::read_verdict(
                &mut BufReader::new(tty.try_clone()?),
                &mut tty,
            )?;
            h::Decision {
                plan_digest: hash.clone(),
                verdict,
                all: None,
                entries: Vec::new(),
            }
        }
    };
    if decision.plan_digest != hash || decision.all.is_some() || !decision.entries.is_empty() {
        return Err(Failure::input(
            "decision",
            "expected the receipt's plan_digest and no held fates",
        )
        .into());
    }
    receipt.decision = Some(decision);
    // Keep the public command as op decide, but digest the original edit.
    receipt.action = Some("update");
    crate::package_update::execute(compiler, req, &intent.directory, receipt)
}
