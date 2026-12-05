//! Finite operator reads share one envelope and one exit fold in both renderers.
use super::{class_name, context::Target, state_json};
use crate::operator::{Answer, Ask, Class, Phase};
use hirsel_cli_args::{self as cli, HelpOption, OpGetOption, ParseError, Request};
use hirsel_core_ids::hex;
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt::{Display, Write};

#[derive(Clone, Copy)]
pub(crate) enum Exit {
    Negative = 1,
    Invalid = 2,
    /// The request is well-formed but needs an explicit consent flag (`needs-allow`).
    NeedsFlag = 4,
    Blocked = 75,
}

#[derive(Serialize)]
pub(crate) struct Failure {
    #[serde(skip)]
    exit: Exit,
    code: &'static str,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) field: Option<&'static str>,
    retry: &'static str,
}

impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    pub(super) fn restore_refusal(&self) -> Class {
        match self.exit {
            Exit::Negative => Class::Store,
            Exit::Invalid | Exit::NeedsFlag => Class::Invalid,
            Exit::Blocked => Class::Busy,
        }
    }

    pub(crate) fn distribution(failure: hirsel_distribution::Failure) -> Self {
        let exit = match failure.code.exit() {
            1 => Exit::Negative,
            2 => Exit::Invalid,
            _ => Exit::Blocked,
        };
        Self {
            exit,
            code: failure.code.name(),
            detail: failure.detail,
            field: failure.field,
            retry: if matches!(exit, Exit::Blocked) {
                "read"
            } else {
                "none"
            },
        }
    }

    pub(crate) fn input(field: &'static str, detail: impl Display) -> Self {
        Self {
            exit: Exit::Invalid,
            code: "InvalidInput",
            field: Some(field),
            detail: detail.to_string(),
            retry: "none",
        }
    }
    pub(crate) fn compiler_resource(detail: &str) -> Self {
        Self {
            exit: Exit::Invalid,
            code: "CompilerResourceRefused",
            detail: detail.into(),
            field: None,
            retry: "none",
        }
    }
    pub(crate) fn without_detail(mut self) -> Self {
        self.detail = String::from("lifecycle observation did not complete");
        self
    }

    pub fn context(detail: impl Display) -> Self {
        Self::input("context", detail)
    }
    pub fn damaged(detail: impl Display) -> Self {
        Self {
            exit: Exit::Negative,
            code: "InvalidReply",
            field: None,
            detail: detail.to_string(),
            retry: "none",
        }
    }
    pub(crate) fn negative(code: &'static str, detail: &str) -> Self {
        Self {
            code,
            detail: detail.into(),
            exit: Exit::Negative,
            field: None,
            retry: "none",
        }
    }

    /// A refusal that the same request with an explicit consent flag would pass; the
    /// detail names the flag and its exact value.
    pub(crate) fn needs_flag(code: &'static str, detail: &str) -> Self {
        Self {
            code,
            detail: detail.into(),
            exit: Exit::NeedsFlag,
            field: None,
            retry: "none",
        }
    }

    pub(crate) fn blocked(code: &'static str, detail: &str) -> Self {
        Self {
            code,
            detail: detail.into(),
            ..Self::disconnected()
        }
    }
    pub(crate) fn decision_required(detail: &str) -> Self {
        Self {
            code: "DecisionInputRequired",
            detail: detail.into(),
            exit: Exit::Blocked,
            field: None,
            retry: "none",
        }
    }

    pub(super) fn recipe_not_local(detail: impl Display) -> Self {
        Self {
            code: "RecipeNotLocal",
            ..Self::input("code-store", detail)
        }
    }

    pub(super) fn is_recipe_not_local(&self) -> bool {
        self.code == "RecipeNotLocal"
    }

    pub(crate) fn needs_decision(&self) -> bool {
        self.code == "DecisionInputRequired"
    }

    pub fn disconnected() -> Self {
        Self {
            exit: Exit::Blocked,
            code: "Unavailable",
            field: None,
            detail: "host disconnected".into(),
            retry: "read",
        }
    }
    pub fn io(error: std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::Interrupted => Self::blocked("Interrupted", "observer detached"),
            ErrorKind::TimedOut => Self::blocked("Deadline", "observation timed out"),
            ErrorKind::PermissionDenied => Self::authority(Class::Denied, error.to_string()),
            ErrorKind::InvalidData => Self::damaged(error),
            ErrorKind::FileTooLarge => Self::negative("FrameTooLarge", &error.to_string()),
            _ => Self {
                detail: error.to_string(),
                ..Self::disconnected()
            },
        }
    }
    pub fn authority(class: Class, detail: String) -> Self {
        let exit = match class {
            Class::Conflict | Class::Invalid => Exit::Invalid,
            Class::Busy | Class::Full | Class::Exhausted => Exit::Blocked,
            _ => Exit::Negative,
        };
        Self {
            exit,
            code: class_name(class),
            detail,
            field: None,
            retry: if matches!(exit, Exit::Blocked) {
                "read"
            } else {
                "none"
            },
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Envelope<'a> {
    pub(crate) v: u8,
    pub(crate) command: &'a str,
    pub(crate) contract: &'static str,
    pub(crate) exit: i32,
    pub(crate) target: Value,
    pub(crate) operation: Value,
    pub(crate) outcome: Value,
    pub(crate) result: Value,
    pub(crate) error: Option<Failure>,
    pub(crate) next: Vec<Value>,
    /// Text the human form prints after the result as is, such as a decision's grant diff.
    #[serde(skip)]
    pub(crate) text: Vec<String>,
}

impl<'a> Envelope<'a> {
    pub(crate) fn read(command: &'a str) -> Self {
        Self {
            v: 1,
            command,
            contract: "read",
            exit: 0,
            target: Value::Null,
            operation: Value::Null,
            outcome: json!({"kind":"Observed","effect":"none"}),
            result: Value::Null,
            error: None,
            next: vec![],
            text: vec![],
        }
    }
    pub(crate) fn fail(&mut self, failure: Failure) {
        self.exit = failure.exit as i32;
        self.outcome = json!({"kind":match failure.exit {
            Exit::Blocked=>"Blocked",Exit::Negative=>"Refused",Exit::Invalid=>"Invalid",
            Exit::NeedsFlag=>"NeedsFlag"
        }, "effect":self.outcome["effect"]});
        self.error = Some(failure);
    }
    pub(crate) fn render(&self, machine: bool) -> i32 {
        self.render_output(machine, false)
    }

    pub(super) fn render_usage_error(&self, machine: bool) -> i32 {
        self.render_output(machine, true)
    }

    fn render_output(&self, machine: bool, usage_error: bool) -> i32 {
        if machine {
            println!("{}", serde_json::to_string(self).unwrap());
            return self.exit;
        }
        if let Some(error) = &self.error {
            if !matches!(error.exit, Exit::NeedsFlag) {
                eprintln!("hirsel: {}: {}", error.code, error.detail);
            }
            if usage_error {
                return self.exit;
            }
        }
        print!("{}", self.human());
        self.exit
    }

    fn human(&self) -> String {
        let mut out = String::new();
        let kind = self.outcome["kind"].as_str().unwrap_or("Unknown");
        let effect = self.outcome["effect"].as_str().unwrap_or("unknown");
        writeln!(
            out,
            "{} {kind} (effect {effect}, exit {})",
            self.command, self.exit
        )
        .unwrap();
        if self.outcome["phase"] != self.result["phase"] {
            write_field(&mut out, "phase", &self.outcome["phase"]);
        }
        write_field(&mut out, "target", &self.target);
        write_field(&mut out, "operation", &self.operation);
        if let Some(error) = &self.error {
            if matches!(error.exit, Exit::NeedsFlag) {
                writeln!(out, "consent {}", terminal_text(&error.detail)).unwrap();
            }
            if let Some(field) = error.field {
                writeln!(out, "field {field}").unwrap();
            }
            if error.retry != "none" {
                writeln!(out, "retry {}", error.retry).unwrap();
            }
        }
        if self.result["action"].is_string() && self.result["plan_digest"].is_string() {
            write_package_plan(&mut out, &self.result["plan"]);
            for key in ["committed", "pending", "plan_digest"] {
                write_field(&mut out, key, &self.result[key]);
            }
        } else if let Some(fields) = self.result.as_object() {
            for (name, value) in fields {
                write_field(&mut out, name, value);
            }
        } else {
            write_field(&mut out, "result", &self.result);
        }
        for line in &self.text {
            writeln!(out, "{line}").unwrap();
        }
        for action in &self.next {
            if let Some(command) = action["command"].as_str() {
                writeln!(out, "next {}", terminal_text(command)).unwrap();
            } else if let (Some(method), Some(operation)) =
                (action["method"].as_str(), action["operation"].as_str())
            {
                if operation == "@RECEIPT.json" {
                    writeln!(out, "Save the plan with --plan --json before deciding.").unwrap();
                }
                writeln!(
                    out,
                    "next hirsel {} {}",
                    terminal_text(method),
                    terminal_text(operation)
                )
                .unwrap();
            } else {
                write_field(&mut out, "next", action);
            }
        }
        out
    }
}

fn terminal_text(value: &str) -> String {
    if value.chars().any(char::is_control) {
        format!("{value:?}")
    } else {
        value.to_owned()
    }
}

fn leaf(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(terminal_text(value)),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::Array(values) if !values.is_empty() => {
            let parts = values.iter().map(leaf).collect::<Option<Vec<_>>>()?;
            Some(parts.join(", "))
        }
        _ => None,
    }
}

fn row_text(value: &Value) -> String {
    value.as_object().map_or_else(
        || leaf(value).unwrap_or_default(),
        |fields| {
            fields
                .iter()
                .filter_map(|(name, value)| {
                    let part = match value {
                        Value::Object(_) => value.get("id").and_then(leaf),
                        Value::Array(rows) if rows.iter().any(Value::is_object) => {
                            Some(format!("{} rows", rows.len()))
                        }
                        _ => leaf(value),
                    }?;
                    Some(format!("{} {part}", terminal_text(name)))
                })
                .collect::<Vec<_>>()
                .join(", ")
        },
    )
}

fn write_field(out: &mut String, name: &str, value: &Value) {
    if let Some(display) = leaf(value).or_else(|| {
        value
            .is_object()
            .then(|| row_text(value))
            .filter(|s| !s.is_empty())
    }) {
        writeln!(out, "{} {display}", terminal_text(name)).unwrap();
    } else if let Some(rows) = value.as_array().filter(|rows| !rows.is_empty()) {
        writeln!(out, "{} ({} rows)", terminal_text(name), rows.len()).unwrap();
        for row in rows {
            let display = row_text(row);
            if !display.is_empty() {
                writeln!(out, "  {display}").unwrap();
            }
        }
    }
}

fn write_package_plan(out: &mut String, plan: &Value) {
    if let Some(packages) = plan["exports"].as_object() {
        for (package, exports) in packages {
            let Some(changes) = exports.as_object().filter(|changes| !changes.is_empty()) else {
                continue;
            };
            writeln!(out, "{} exports", terminal_text(package)).unwrap();
            for (path, change) in changes {
                for (field, sign) in [("before", '-'), ("after", '+')] {
                    if let Some(signature) = leaf(&change[field]) {
                        writeln!(out, "  {sign} {}  {signature}", terminal_text(path)).unwrap();
                    }
                }
            }
        }
    }
    if let Some(packages) = plan["authority"].as_object() {
        for (package, authority) in packages {
            let after = leaf(&authority["after"]).unwrap_or_else(|| "unknown".into());
            let before = leaf(&authority["before"]);
            let verdict = match before {
                Some(before) if before != after => format!("{before} -> {after}"),
                _ => after,
            };
            writeln!(out, "{} authority {verdict}", terminal_text(package)).unwrap();
        }
    }
}

pub(crate) fn invalid(name: &str, detail: String, json: bool) -> i32 {
    let mut envelope = Envelope::read(name);
    envelope.fail(Failure::input("arguments", detail));
    envelope.render(json)
}

pub(crate) fn invalid_parse(name: &str, error: ParseError, json: bool) -> i32 {
    let mut env = Envelope::read(name);
    let failure = match error {
        ParseError::UnknownCommand(command) => {
            env.fail(Failure::input("arguments", unknown_command(&command)));
            return env.render_usage_error(json);
        }
        ParseError::Arguments(detail) => Failure::input("arguments", detail),
        ParseError::Duplicate {
            option,
            positional,
            wait,
        } => {
            let store = positional.is_some_and(|s| s.starts_with("store/"));
            env.contract = match name {
                "op get" | "op decide" if wait => "wait",
                "deploy" | "rollback" | "op decide" => "submit",
                "host retire" => "plan",
                _ => "read",
            };
            match name {
                "op get" if store => {
                    Failure::input("options", "a store operation takes --json or --wait")
                }
                "op get" => Failure::input(
                    option.trim_start_matches('-'),
                    format!("{option} given twice"),
                ),
                "op decide" if store => {
                    Failure::input("options", "unexpected or duplicate store decision option")
                }
                "store restore" => Failure::input("arguments", "duplicate or unrelated option"),
                "store archive verify" | "store archive expire" => {
                    Failure::input("options", "duplicate or unrelated archive option")
                }
                _ => Failure::input("arguments", "duplicate option"),
            }
        }
    };
    env.fail(failure);
    env.render(json)
}

fn unknown_command(name: &str) -> String {
    use hirsel_core_driver::diagnostics::spelling_distance;

    let qualified = name.contains(' ');
    let nearest = cli::COMMANDS.iter().min_by_key(|command| {
        let spelling = if qualified {
            command.name
        } else {
            command.name.rsplit(' ').next().unwrap_or(command.name)
        };
        (
            spelling_distance(spelling, name),
            command.name.contains(' '),
            command.name,
        )
    });
    let mut detail = format!("unknown command `{name}`");
    if let Some(command) = nearest {
        use std::fmt::Write as _;
        write!(detail, ". Did you mean `hirsel {}`?", command.name).unwrap();
    }
    detail
}

pub(crate) fn help(request: Request<HelpOption>) -> i32 {
    let path = request
        .positional
        .into_iter()
        .chain(request.arguments)
        .collect::<Vec<_>>()
        .join(" ");
    let machine = request.options.contains(&HelpOption::Json);
    let target = if path.is_empty() {
        None
    } else {
        match cli::named(&path) {
            Ok(cmd) => Some(cmd),
            Err(_) => return invalid_parse("help", ParseError::UnknownCommand(path), machine),
        }
    };
    schema_help(target, machine)
}

pub(crate) fn schema_help(target: Option<&cli::CommandSpec>, machine: bool) -> i32 {
    if !machine {
        print!("{}", cli::help(target));
        return 0;
    }
    let mut envelope = Envelope::read("help");
    envelope.result = match target {
        Some(cmd) => cli::describe(cmd),
        None => json!({"commands":cli::COMMANDS.iter().map(cli::describe).collect::<Vec<_>>()}),
    };
    envelope.render(true)
}

pub(crate) fn get(request: Request<OpGetOption>) -> i32 {
    let machine = request.options.contains(&OpGetOption::Json);
    let mut envelope = Envelope::read("op get");
    if request
        .options
        .iter()
        .any(|o| matches!(o, OpGetOption::Wait(_)))
    {
        envelope.contract = "wait";
    }
    if let Err(failure) = observe(request, &mut envelope) {
        envelope.fail(failure);
    }
    envelope.render(machine)
}

fn observe(mut request: Request<OpGetOption>, envelope: &mut Envelope<'_>) -> Result<(), Failure> {
    if let Some(path) = request
        .positional
        .as_deref()
        .and_then(|s| s.strip_prefix('@'))
    {
        let reply = super::saved_plan::read(path)?;
        request.positional = Some(super::saved_plan::SavedPlan::parse(&reply)?.id.into());
    }
    if request
        .positional
        .as_deref()
        .is_some_and(|s| s.starts_with("store/"))
    {
        return super::pitr_decision::get(request, envelope);
    }
    let (authority, id) = hirsel_cli_args::operation_id(request.positional.as_deref())
        .map_err(|e| Failure::input("operation", e))?;
    let mut context = None;
    let mut wait = None;
    for option in request.options {
        match option {
            OpGetOption::Context(name) => context = Some(name),
            OpGetOption::Wait(limit) => wait = Some(super::wait::Wait::start(limit)?),
            OpGetOption::Json => {}
        }
    }
    let target = Target::resolve(context.as_deref())?;
    envelope.target = json!(target);
    let qualified = format!("host/{authority:032x}/{}", hex::encode(&id));
    envelope.operation = json!({"kind":"host","authority":format!("{authority:032x}"),"request_id":hex::encode(&id),"id":qualified,"evidence":"authority_catalog"});
    loop {
        let query = Ask::Status(id.to_vec());
        let answer = target.query(authority, &query, wait.as_ref())?;
        let (d, principal, group, phase) = match answer {
            Answer::State(d, principal, group, _, phase) if d == id => (d, principal, group, phase),
            Answer::Error(class, detail) => return Err(Failure::authority(class, detail)),
            _ => return Err(Failure::damaged("host did not return the requested row")),
        };
        envelope.target["group"] = json!(group.name);
        envelope.target["incarnation"] = json!(group.incarnation.to_string());
        let effect = match &phase {
            Phase::Retired => "retired",
            Phase::AwaitStore(_) => "awaiting_store",
            Phase::Retiring => "retiring",
            Phase::Installed(..) => "committed",
            Phase::Undecided(..) | Phase::Pending(..) => "possible",
            _ => "none",
        };
        envelope.result = state_json(&d, &principal, &group, &phase);
        let phase_label = envelope.result["phase"].clone();
        if matches!(phase, Phase::AwaitDecision(_)) {
            match target.query(authority, &Ask::Plan(id.to_vec()), wait.as_ref())? {
                Answer::Plan(plan, hash) => {
                    super::conversation::validate(&plan, &hash, authority, &id)?;
                    let principal = envelope.result["principal"].take();
                    envelope.result = super::conversation::plan_json(&plan, &hash);
                    envelope.result["principal"] = principal;
                }
                Answer::State(..) => continue,
                Answer::Error(class, detail) => return Err(Failure::authority(class, detail)),
                _ => return Err(Failure::damaged("expected the held plan")),
            }
        }
        envelope.outcome = json!({"kind":"Observed","phase":phase_label,"effect":effect});
        envelope.next.clear();
        if !matches!(
            phase,
            Phase::Retired | Phase::Installed(..) | Phase::Failed(..)
        ) {
            let method = if matches!(phase, Phase::AwaitDecision(..)) {
                "op decide"
            } else {
                "op get"
            };
            envelope
                .next
                .push(json!({"method":method,"operation":qualified}));
        }
        let Some(wait) = &wait else { return Ok(()) };
        let (kind, code) = match phase {
            Phase::Installed(_, _, report)
                if matches!(report.pause, crate::operator::Pause::StartFailed(_)) =>
            {
                ("Failed", 1)
            }
            Phase::Retired | Phase::Installed(..) => ("Completed", 0),
            Phase::Failed(..) => ("Failed", 1),
            Phase::Undecided(..) => ("Undecided", 75),
            Phase::AwaitDecision(..) => ("AwaitDecision", 75),
            _ => {
                wait.poll()?;
                continue;
            }
        };
        envelope.exit = code;
        envelope.outcome["kind"] = json!(kind);
        return Ok(());
    }
}

pub(crate) fn tape_export(req: Request<cli::TapeOption>) -> i32 {
    use cli::TapeOption as O;
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read(req.command.name);
    env.contract = "execute";
    let result = (|| {
        let source = req
            .positional
            .ok_or_else(|| Failure::input("tape", "select a tape file"))?;
        let outputs = req
            .options
            .iter()
            .filter_map(|o| match o {
                O::TapeOut(path) => Some(path),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [out] = outputs.as_slice() else {
            return Err(Failure::input("out", "supply exactly one --out FILE"));
        };
        let inspect = req.command.name == "tape inspect";
        if inspect && !req.options.contains(&O::IncludeCredentials) {
            return Err(Failure::input(
                "include-credentials",
                "tape inspect requires --include-credentials",
            ));
        }
        if inspect {
            crate::tape_cli::inspect_to(source.as_ref(), out.as_ref())
                .map_err(|error| Failure::authority(Class::Invalid, error.to_string()))?;
        } else {
            let state = req.options.iter().find_map(|option| match option {
                O::HostState(path) => Some(std::path::PathBuf::from(path)),
                _ => None,
            });
            super::desk::export(source.as_ref(), out.as_ref(), state)?;
        }
        env.result = json!({"file":out});
        env.outcome = json!({"kind":"Exported","effect":"committed"});
        Ok(())
    })();
    if let Err(error) = result {
        env.fail(error);
    }
    env.render(json)
}

#[cfg(test)]
#[path = "finite_render_tests.rs"]
mod render_tests;
