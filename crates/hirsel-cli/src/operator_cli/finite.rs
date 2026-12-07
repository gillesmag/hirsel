//! Finite operator reads and commands share one canonical `hirsel_envelope::Envelope<Value>`
//! and one exit fold in both renderers (`G-99`: `v: 2`, top-level `diagnostics`).
use super::{class_refusal_code, context::Target, state_json};
use crate::operator::{Answer, Ask, Class, Phase};
use hirsel_cli_args::{self as cli, HelpOption, OpGetOption, ParseError, Request};
use hirsel_core_ids::hex;
pub(crate) use hirsel_envelope::{
    ContractMode, Diagnostic, DiagnosticKind, DiagnosticSeverity, Effect, ExitClass, NextAction,
    Outcome, Refusal, RefusalCode, RepairFact, RetryPolicy, SCHEMA_VERSION,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::fmt::{Display, Write};
use std::ops::{Deref, DerefMut};

/// Structured CLI refusal carrying a `Refusal` summary, >= 1 `Diagnostic`, and optional follow-up actions.
pub(crate) struct Failure {
    pub(crate) refusal: Refusal,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) next: Vec<NextAction>,
    pub(crate) exit_override: Option<i32>,
    /// The rerun that repairs this refusal, once the envelope knows its own command line.
    pub(crate) rerun: Option<Rerun>,
}

/// The same command line again, without the options spelled in `drop` and with `add`: a
/// consent flag's rerun, or the bare rerun after a `next` edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rerun {
    pub(crate) drop: Vec<&'static str>,
    pub(crate) add: Vec<String>,
    pub(crate) summary: &'static str,
}

impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.refusal.message)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    pub(crate) fn new(
        code: RefusalCode,
        exit_class: ExitClass,
        detail: impl Display,
        retry: RetryPolicy,
        field: Option<String>,
    ) -> Self {
        let refusal = Refusal::new(code, exit_class, detail.to_string(), retry, field);
        let diag = Diagnostic::from_refusal(&refusal);
        Self {
            refusal,
            diagnostics: vec![diag],
            next: Vec::new(),
            exit_override: None,
            rerun: None,
        }
    }

    pub(crate) fn with_diagnostics(refusal: Refusal, mut diagnostics: Vec<Diagnostic>) -> Self {
        if !diagnostics
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Error)
        {
            diagnostics.insert(0, Diagnostic::from_refusal(&refusal));
        }
        Self {
            refusal,
            diagnostics,
            next: Vec::new(),
            exit_override: None,
            rerun: None,
        }
    }

    pub(crate) fn with_next(mut self, next: Vec<NextAction>) -> Self {
        self.next = next;
        self
    }

    /// Repaired by the same command line with `add` in place of each `drop` option.
    pub(crate) fn with_rerun(mut self, drop: &[&'static str], add: Vec<String>) -> Self {
        self.rerun = Some(Rerun {
            drop: drop.to_vec(),
            add,
            summary: "rerun with consent",
        });
        self
    }

    /// Repaired by its `next` edits, then the same command line again.
    pub(crate) fn with_edits(mut self, edits: Vec<NextAction>) -> Self {
        if !edits.is_empty() {
            self.next.extend(edits);
            self.rerun = Some(Rerun {
                drop: Vec::new(),
                add: Vec::new(),
                summary: "rerun after the edit",
            });
        }
        self
    }

    pub(crate) fn with_exit(mut self, exit: i32) -> Self {
        self.exit_override = Some(exit);
        self
    }

    pub(crate) fn field(&self) -> Option<&str> {
        self.refusal.field.as_deref()
    }

    pub(crate) fn exit_code(&self) -> i32 {
        self.exit_override
            .unwrap_or_else(|| self.refusal.exit_class.code())
    }

    pub(super) fn restore_refusal(&self) -> Class {
        match self.refusal.exit_class {
            ExitClass::Invalid | ExitClass::NeedsFlag => Class::Invalid,
            ExitClass::Blocked => Class::Busy,
            _ => Class::Store,
        }
    }

    pub(crate) fn distribution(failure: hirsel_distribution::Failure) -> Self {
        let (refusal, diagnostics, next) = failure.to_envelope_parts();
        Self {
            refusal,
            diagnostics,
            next,
            exit_override: None,
            rerun: None,
        }
    }

    pub(crate) fn input(field: &'static str, detail: impl Display) -> Self {
        Self::new(
            RefusalCode::InvalidInput,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            Some(field.to_owned()),
        )
    }

    pub(crate) fn unsupported_version(detail: impl Display) -> Self {
        Self::new(
            RefusalCode::UnsupportedEnvelopeVersion,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            Some("v".to_owned()),
        )
    }

    pub(crate) fn compiler_resource(detail: &str) -> Self {
        Self::new(
            RefusalCode::CompilerResourceRefused,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            None,
        )
    }

    pub(crate) fn without_detail(mut self) -> Self {
        let redacted = Refusal::redacted(
            self.refusal.code,
            self.refusal.exit_class,
            "lifecycle observation did not complete",
            self.refusal.retry,
        );
        self.diagnostics = vec![Diagnostic::from_refusal(&redacted)];
        self.refusal = redacted;
        self
    }

    pub fn context(detail: impl Display) -> Self {
        Self::input("context", detail)
    }

    pub fn damaged(detail: impl Display) -> Self {
        Self::new(
            RefusalCode::InvalidReply,
            ExitClass::Negative,
            detail,
            RetryPolicy::None,
            None,
        )
    }

    pub(crate) fn negative(code: RefusalCode, detail: &str) -> Self {
        Self::new(code, ExitClass::Negative, detail, RetryPolicy::None, None)
    }

    /// A refusal that the same request with an explicit consent flag would pass; the
    /// detail names the flag and its exact value.
    pub(crate) fn needs_flag(code: RefusalCode, detail: &str) -> Self {
        Self::new(code, ExitClass::NeedsFlag, detail, RetryPolicy::None, None)
    }

    pub(crate) fn blocked(code: RefusalCode, detail: &str) -> Self {
        Self::new(code, ExitClass::Blocked, detail, RetryPolicy::Read, None)
    }

    pub(crate) fn decision_required(detail: &str) -> Self {
        Self::new(
            RefusalCode::DecisionInputRequired,
            ExitClass::Blocked,
            detail,
            RetryPolicy::None,
            None,
        )
    }

    pub(super) fn recipe_not_local(detail: impl Display) -> Self {
        Self::new(
            RefusalCode::RecipeNotLocal,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            Some("code-store".to_owned()),
        )
    }

    pub(super) fn is_recipe_not_local(&self) -> bool {
        self.refusal.code == RefusalCode::RecipeNotLocal
    }

    pub(crate) fn needs_decision(&self) -> bool {
        self.refusal.code == RefusalCode::DecisionInputRequired
    }

    pub fn disconnected() -> Self {
        Self::blocked(RefusalCode::Unavailable, "host disconnected")
    }

    pub fn io(error: std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::Interrupted => Self::blocked(RefusalCode::Interrupted, "observer detached"),
            ErrorKind::TimedOut => Self::blocked(RefusalCode::Deadline, "observation timed out"),
            ErrorKind::PermissionDenied => Self::authority(Class::Denied, error.to_string()),
            ErrorKind::InvalidData => Self::damaged(error),
            ErrorKind::FileTooLarge => {
                Self::negative(RefusalCode::FrameTooLarge, &error.to_string())
            }
            _ => Self::blocked(RefusalCode::Unavailable, &error.to_string()),
        }
    }

    pub fn authority(class: Class, detail: String) -> Self {
        let exit_class = match class {
            Class::Conflict | Class::Invalid => ExitClass::Invalid,
            Class::Busy | Class::Full | Class::Exhausted => ExitClass::Blocked,
            _ => ExitClass::Negative,
        };
        let retry = if matches!(exit_class, ExitClass::Blocked) {
            RetryPolicy::Read
        } else {
            RetryPolicy::None
        };
        Self::new(class_refusal_code(class), exit_class, detail, retry, None)
    }
}

pub(crate) fn next_op_decide(
    operation: impl Into<String>,
    plan_digest: Option<String>,
) -> NextAction {
    let operation = operation.into();
    NextAction::OpDecide {
        argv: vec![
            "hirsel".into(),
            "op".into(),
            "decide".into(),
            operation.clone(),
        ],
        operation,
        plan_digest,
    }
}

pub(crate) fn next_op_get(operation: impl Into<String>) -> NextAction {
    let operation = operation.into();
    NextAction::Argv {
        argv: vec!["hirsel".into(), "op".into(), "get".into(), operation],
        method: Some("op get".into()),
        summary: None,
    }
}

pub(crate) fn next_command(command: &str) -> NextAction {
    NextAction::Argv {
        argv: command.split_whitespace().map(str::to_owned).collect(),
        method: None,
        summary: None,
    }
}

/// Thin human-presentation wrapper over the single canonical `hirsel_envelope::Envelope<Value>`.
#[derive(Clone, Debug)]
pub(crate) struct Envelope {
    pub(crate) inner: hirsel_envelope::Envelope<Value>,
    /// Text the human form prints after the result as is, such as a decision's grant diff.
    pub(crate) text: Vec<String>,
    /// The command line this envelope answers, from which a refusal's rerun is named.
    pub(crate) rerun: Option<cli::CommandLine>,
}

impl Deref for Envelope {
    type Target = hirsel_envelope::Envelope<Value>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for Envelope {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl Serialize for Envelope {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.inner.serialize(serializer)
    }
}

impl Envelope {
    pub(crate) fn read(command: impl Into<Cow<'static, str>>) -> Self {
        Self {
            inner: hirsel_envelope::Envelope::read(command),
            text: Vec::new(),
            rerun: None,
        }
    }

    pub(crate) fn fail(&mut self, failure: Failure) {
        let exit = failure.exit_code();
        self.inner
            .fail_with_exit(exit, failure.refusal, failure.diagnostics);
        self.inner.next.extend(failure.next);
        if let (Some(rerun), Some(line)) = (failure.rerun, &self.rerun) {
            self.inner.next.push(NextAction::Argv {
                argv: line.argv(&rerun.drop, &rerun.add),
                method: None,
                summary: Some(rerun.summary.to_owned()),
            });
        }
    }

    pub(crate) fn set_target(&mut self, value: Value) {
        self.inner.target = if value.is_null() { None } else { Some(value) };
    }

    pub(crate) fn target_mut(&mut self) -> &mut Value {
        self.inner.target.get_or_insert_with(|| json!({}))
    }

    pub(crate) fn set_operation(&mut self, value: Value) {
        self.inner.operation = if value.is_null() { None } else { Some(value) };
    }

    pub(crate) fn operation_mut(&mut self) -> &mut Value {
        self.inner.operation.get_or_insert_with(|| json!({}))
    }

    pub(crate) fn set_result(&mut self, value: Value) {
        self.inner.result = if value.is_null() { None } else { Some(value) };
    }

    pub(crate) fn result_mut(&mut self) -> &mut Value {
        self.inner.result.get_or_insert_with(|| json!({}))
    }

    pub(crate) fn result_ref(&self) -> &Value {
        static NULL: Value = Value::Null;
        self.inner.result.as_ref().unwrap_or(&NULL)
    }

    pub(crate) fn set_outcome(&mut self, kind: impl Into<String>, effect: Effect) {
        self.inner.outcome = Outcome::new(kind, effect);
    }

    pub(crate) fn render(&mut self, machine: bool) -> i32 {
        self.render_output(machine, false)
    }

    pub(super) fn render_usage_error(&mut self, machine: bool) -> i32 {
        self.render_output(machine, true)
    }

    fn render_output(&mut self, machine: bool, usage_error: bool) -> i32 {
        self.inner.normalize();
        if machine {
            return cli::render::emit_json(&mut self.inner);
        }
        cli::exits::admit(&self.inner.command, self.inner.exit);
        if let Some(error) = &self.inner.error {
            if !matches!(error.exit_class, ExitClass::NeedsFlag) {
                eprintln!("hirsel: {}: {}", error.code, error.message);
            }
            if usage_error {
                return self.inner.exit;
            }
        }
        print!("{}", self.human());
        self.inner.exit
    }

    pub(crate) fn human(&self) -> String {
        let mut out = String::new();
        let kind = &self.inner.outcome.kind;
        let effect = self.inner.outcome.effect.as_str();
        writeln!(
            out,
            "{} {kind} (effect {effect}, exit {})",
            self.inner.command, self.inner.exit
        )
        .unwrap();
        let result = self.result_ref();
        if let Some(phase) = &self.inner.outcome.phase
            && result.get("phase").and_then(Value::as_str) != Some(phase.as_str())
        {
            writeln!(out, "phase {}", terminal_text(phase)).unwrap();
        }
        if let Some(target) = &self.inner.target {
            write_field(&mut out, "target", target);
        }
        if let Some(operation) = &self.inner.operation {
            write_field(&mut out, "operation", operation);
        }
        if let Some(error) = &self.inner.error {
            if matches!(error.exit_class, ExitClass::NeedsFlag) {
                writeln!(out, "consent {}", terminal_text(&error.message)).unwrap();
            }
            if let Some(field) = &error.field {
                writeln!(out, "field {field}").unwrap();
            }
            match error.retry {
                RetryPolicy::None => {}
                RetryPolicy::Read => writeln!(out, "retry read").unwrap(),
                RetryPolicy::After { after_seconds } => {
                    writeln!(out, "retry after {after_seconds}s").unwrap()
                }
            }
        }
        if result["action"].is_string() && result["plan_digest"].is_string() {
            write_package_plan(&mut out, &result["plan"]);
            for key in ["committed", "pending", "plan_digest"] {
                write_field(&mut out, key, &result[key]);
            }
        } else if let Some(fields) = result.as_object() {
            for (name, value) in fields {
                write_field(&mut out, name, value);
            }
        } else {
            write_field(&mut out, "result", result);
        }
        for line in &self.text {
            writeln!(out, "{line}").unwrap();
        }
        for action in &self.inner.next {
            match action {
                NextAction::OpDecide {
                    operation, argv, ..
                } => {
                    if operation == "@RECEIPT.json" {
                        writeln!(out, "Save the plan with --plan --json before deciding.").unwrap();
                    }
                    writeln!(out, "next {}", shell_words(argv)).unwrap();
                }
                NextAction::Argv { argv, .. }
                | NextAction::Fix { argv, .. }
                | NextAction::Explain { argv, .. } => {
                    writeln!(out, "next {}", shell_words(argv)).unwrap();
                }
                NextAction::Edit { fix, .. } => {
                    for edit in &fix.edits {
                        let at = edit.line.map_or_else(
                            || format!("bytes {}..{}", edit.span.start, edit.span.end),
                            |line| format!("{line}:{}", edit.column.unwrap_or(1)),
                        );
                        let change = if edit.old.is_empty() {
                            format!("insert {}", terminal_text(&edit.text))
                        } else {
                            format!(
                                "replace {} with {}",
                                terminal_text(&edit.old),
                                terminal_text(&edit.text)
                            )
                        };
                        writeln!(
                            out,
                            "next edit {}:{at}: {change}",
                            terminal_text(&edit.module)
                        )
                        .unwrap();
                    }
                }
            }
        }
        out
    }
}

/// `argv` as one line a POSIX shell reads back as the same words.
fn shell_words(argv: &[String]) -> String {
    let words: Vec<String> = argv
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./:=@,+%^".contains(&b));
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect();
    terminal_text(&words.join(" "))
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
    let mut envelope = Envelope::read(name.to_owned());
    envelope.fail(Failure::input("arguments", detail));
    envelope.render(json)
}

pub(crate) fn invalid_parse(name: &str, error: ParseError, json: bool) -> i32 {
    let mut env = Envelope::read(name.to_owned());
    env.contract = cli::default_contract(name);
    let failure = match error {
        ParseError::UnknownCommand(command) => {
            let (detail, suggestion) = unknown_command(&command);
            let mut f = Failure::input("arguments", detail);
            if let Some(diag) = f.diagnostics.first_mut() {
                diag.repair = Some(RepairFact::UnknownCommand {
                    written: command,
                    suggestion: suggestion.map(str::to_owned),
                });
            }
            env.fail(f);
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
                "op get" | "op decide" if wait => ContractMode::Wait,
                "deploy" | "rollback" | "op decide" => ContractMode::Submit,
                "host retire" => ContractMode::Plan,
                _ => ContractMode::Read,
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
                _ => Failure::input("arguments", "duplicate option"),
            }
        }
    };
    env.fail(failure);
    if json && cli::render::is_stream_command(name) {
        return cli::render::emit_stream_end(json!({"command": name}), &mut env.inner);
    }
    env.render(json)
}

fn unknown_command(name: &str) -> (String, Option<&'static str>) {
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
    let suggestion = nearest.map(|command| {
        use std::fmt::Write as _;
        write!(detail, ". Did you mean `hirsel {}`?", command.name).unwrap();
        command.name
    });
    (detail, suggestion)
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
    let result = match target {
        Some(cmd) => {
            let mut described = cli::describe(cmd);
            described["$defs"] = hirsel_envelope::schema::shared_defs();
            described
        }
        None => json!({
            "commands": cli::COMMANDS.iter().map(cli::describe).collect::<Vec<_>>(),
            "defs": hirsel_envelope::schema::shared_defs(),
        }),
    };
    envelope.set_result(result);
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
        envelope.contract = ContractMode::Wait;
    }
    if let Err(failure) = observe(request, &mut envelope) {
        envelope.fail(failure);
    }
    envelope.render(machine)
}

fn observe(mut request: Request<OpGetOption>, envelope: &mut Envelope) -> Result<(), Failure> {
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
    envelope.set_target(json!(target));
    let qualified = format!("host/{authority:032x}/{}", hex::encode(&id));
    envelope.set_operation(json!({
        "kind":"host",
        "authority":format!("{authority:032x}"),
        "request_id":hex::encode(&id),
        "id":qualified,
        "evidence":"authority_catalog"
    }));
    loop {
        let query = Ask::Status(id.to_vec());
        let answer = target.query(authority, &query, wait.as_ref())?;
        let (d, principal, group, phase) = match answer {
            Answer::State(d, principal, group, _, phase) if d == id => (d, principal, group, phase),
            Answer::Error(class, detail) => return Err(Failure::authority(class, detail)),
            _ => return Err(Failure::damaged("host did not return the requested row")),
        };
        envelope.target_mut()["group"] = json!(group.name);
        envelope.target_mut()["incarnation"] = json!(group.incarnation.to_string());
        let effect = match &phase {
            Phase::Retired => Effect::Retired,
            Phase::AwaitStore(_) => Effect::AwaitingStore,
            Phase::Retiring => Effect::Retiring,
            Phase::Installed(..) => Effect::Committed,
            Phase::Undecided(..) | Phase::Pending(..) => Effect::Possible,
            _ => Effect::None,
        };
        let state = state_json(&d, &principal, &group, &phase);
        let phase_label = state["phase"].as_str().map(str::to_owned);
        envelope.set_result(state);
        if matches!(phase, Phase::AwaitDecision(_)) {
            match target.query(authority, &Ask::Plan(id.to_vec()), wait.as_ref())? {
                Answer::Plan(plan, hash) => {
                    super::conversation::validate(&plan, &hash, authority, &id)?;
                    let principal = envelope.result_mut()["principal"].take();
                    let mut plan_val = super::conversation::plan_json(&plan, &hash);
                    plan_val["principal"] = principal;
                    envelope.set_result(plan_val);
                }
                Answer::State(..) => continue,
                Answer::Error(class, detail) => return Err(Failure::authority(class, detail)),
                _ => return Err(Failure::damaged("expected the held plan")),
            }
        }
        envelope.outcome = Outcome {
            kind: "Observed".into(),
            effect,
            phase: phase_label.clone(),
        };
        envelope.next.clear();
        if !matches!(
            phase,
            Phase::Retired | Phase::Installed(..) | Phase::Failed(..)
        ) {
            let action = if matches!(phase, Phase::AwaitDecision(..)) {
                next_op_decide(qualified.clone(), None)
            } else {
                next_op_get(qualified.clone())
            };
            envelope.next.push(action);
        }
        let Some(wait) = &wait else { return Ok(()) };
        let (kind, failure) = match phase {
            Phase::Installed(_, _, report)
                if matches!(report.pause, crate::operator::Pause::StartFailed(_)) =>
            {
                (
                    "Failed",
                    Some(Failure::negative(
                        RefusalCode::Failed,
                        "installed workload failed to start",
                    )),
                )
            }
            Phase::Retired | Phase::Installed(..) => ("Completed", None),
            Phase::Failed(_, detail, _) => (
                "Failed",
                Some(Failure::negative(RefusalCode::Failed, &detail)),
            ),
            Phase::Undecided(..) => (
                "Undecided",
                Some(Failure::blocked(
                    RefusalCode::Unavailable,
                    "operation outcome is undecided",
                )),
            ),
            Phase::AwaitDecision(..) => (
                "AwaitDecision",
                Some(Failure::decision_required("operation awaits decision")),
            ),
            _ => {
                wait.poll()?;
                continue;
            }
        };
        if let Some(failure) = failure {
            envelope.fail(failure);
        }
        envelope.outcome.kind = kind.into();
        envelope.outcome.phase = phase_label;
        return Ok(());
    }
}

pub(crate) fn tape_export(req: Request<cli::TapeOption>) -> i32 {
    use cli::TapeOption as O;
    let json = req.options.contains(&O::Json);
    let mut env = Envelope::read(req.command.name);
    env.contract = ContractMode::Execute;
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
        env.set_result(json!({"file":out}));
        env.set_outcome("Exported", Effect::Committed);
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
