//! Finite operator reads and commands share one canonical `hirsel_envelope::Envelope<Value>`
//! and one exit fold in both renderers (`G-99`: `v: 2`, top-level `diagnostics`).
use hirsel_cli_args::{self as cli, HelpOption, ParseError, Request};
pub use hirsel_envelope::{
    ContractMode, Diagnostic, DiagnosticKind, DiagnosticSeverity, Effect, ExitClass, NextAction,
    Outcome, Refusal, RefusalCode, RepairFact, RetryPolicy, SCHEMA_VERSION,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::fmt::{Display, Write};
use std::ops::{Deref, DerefMut};

/// Structured CLI refusal carrying a `Refusal` summary, >= 1 `Diagnostic`, and optional follow-up actions.
pub struct Failure {
    pub refusal: Refusal,
    pub diagnostics: Vec<Diagnostic>,
    pub next: Vec<NextAction>,
    pub exit_override: Option<i32>,
    /// The rerun that repairs this refusal, once the envelope knows its own command line.
    pub rerun: Option<Rerun>,
}

/// The same command line again, without the options spelled in `drop` and with `add`: a
/// consent flag's rerun, or the bare rerun after a `next` edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rerun {
    pub drop: Vec<&'static str>,
    pub add: Vec<String>,
    pub summary: &'static str,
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
    pub fn budget(
        field: &str,
        message: impl Display,
        knob: Option<&str>,
        amount: u128,
        limit: u64,
        unit: &str,
    ) -> Self {
        let mut failure = Self::new(
            RefusalCode::Full,
            ExitClass::Invalid,
            message,
            RetryPolicy::None,
            Some(field.to_owned()),
        );
        failure.diagnostics[0].repair = Some(RepairFact::BudgetExceeded {
            knob: knob.map(str::to_owned),
            amount: Some(amount.into()),
            limit,
            unit: unit.to_owned(),
        });
        failure
    }

    pub fn new(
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

    pub fn with_diagnostics(refusal: Refusal, mut diagnostics: Vec<Diagnostic>) -> Self {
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

    pub fn with_next(mut self, next: Vec<NextAction>) -> Self {
        self.next = next;
        self
    }

    /// Repaired by the same command line with `add` in place of each `drop` option.
    pub fn with_rerun(mut self, drop: &[&'static str], add: Vec<String>) -> Self {
        self.rerun = Some(Rerun {
            drop: drop.to_vec(),
            add,
            summary: "rerun with consent",
        });
        self
    }

    /// Repaired by its `next` edits, then the same command line again.
    pub fn with_edits(mut self, edits: Vec<NextAction>) -> Self {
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

    pub fn with_exit(mut self, exit: i32) -> Self {
        self.exit_override = Some(exit);
        self
    }

    pub fn field(&self) -> Option<&str> {
        self.refusal.field.as_deref()
    }

    pub fn exit_code(&self) -> i32 {
        self.exit_override
            .unwrap_or_else(|| self.refusal.exit_class.code())
    }

    pub fn distribution(failure: hirsel_distribution::Failure) -> Self {
        let (refusal, diagnostics, next) = failure.to_envelope_parts();
        Self {
            refusal,
            diagnostics,
            next,
            exit_override: None,
            rerun: None,
        }
    }

    pub fn input(field: &'static str, detail: impl Display) -> Self {
        Self::new(
            RefusalCode::InvalidInput,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            Some(field.to_owned()),
        )
    }

    pub fn unsupported_version(detail: impl Display) -> Self {
        Self::new(
            RefusalCode::UnsupportedEnvelopeVersion,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            Some("v".to_owned()),
        )
    }

    pub fn compiler_resource(detail: &str) -> Self {
        Self::new(
            RefusalCode::CompilerResourceRefused,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            None,
        )
    }

    pub fn without_detail(mut self) -> Self {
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

    pub fn negative(code: RefusalCode, detail: &str) -> Self {
        Self::new(code, ExitClass::Negative, detail, RetryPolicy::None, None)
    }

    /// A refusal that the same request with an explicit consent flag would pass; the
    /// detail names the flag and its exact value.
    pub fn needs_flag(code: RefusalCode, detail: &str) -> Self {
        Self::new(code, ExitClass::NeedsFlag, detail, RetryPolicy::None, None)
    }

    pub fn blocked(code: RefusalCode, detail: &str) -> Self {
        Self::new(code, ExitClass::Blocked, detail, RetryPolicy::Read, None)
    }

    pub fn decision_required(detail: &str) -> Self {
        Self::new(
            RefusalCode::DecisionInputRequired,
            ExitClass::Blocked,
            detail,
            RetryPolicy::None,
            None,
        )
    }

    pub fn recipe_not_local(detail: impl Display) -> Self {
        Self::new(
            RefusalCode::RecipeNotLocal,
            ExitClass::Invalid,
            detail,
            RetryPolicy::None,
            Some("code-store".to_owned()),
        )
    }

    pub fn is_recipe_not_local(&self) -> bool {
        self.refusal.code == RefusalCode::RecipeNotLocal
    }

    pub fn needs_decision(&self) -> bool {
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
            ErrorKind::PermissionDenied => Self::authority(RefusalCode::Denied, error.to_string()),
            ErrorKind::InvalidData => Self::damaged(error),
            ErrorKind::FileTooLarge => {
                Self::negative(RefusalCode::FrameTooLarge, &error.to_string())
            }
            _ => Self::blocked(RefusalCode::Unavailable, &error.to_string()),
        }
    }

    pub fn authority(code: impl Into<RefusalCode>, detail: String) -> Self {
        let code = code.into();
        let exit_class = match code {
            RefusalCode::Conflict | RefusalCode::InvalidInput => ExitClass::Invalid,
            RefusalCode::Busy | RefusalCode::Full | RefusalCode::Exhausted => ExitClass::Blocked,
            _ => ExitClass::Negative,
        };
        let retry = if matches!(exit_class, ExitClass::Blocked) {
            RetryPolicy::Read
        } else {
            RetryPolicy::None
        };
        Self::new(code, exit_class, detail, retry, None)
    }
}

pub fn next_op_decide(operation: impl Into<String>, plan_digest: Option<String>) -> NextAction {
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

pub fn next_op_get(operation: impl Into<String>) -> NextAction {
    let operation = operation.into();
    NextAction::Argv {
        argv: vec!["hirsel".into(), "op".into(), "get".into(), operation],
        method: Some("op get".into()),
        summary: None,
    }
}

pub fn next_command(command: &str) -> NextAction {
    NextAction::Argv {
        argv: command.split_whitespace().map(str::to_owned).collect(),
        method: None,
        summary: None,
    }
}

/// Thin human-presentation wrapper over the single canonical `hirsel_envelope::Envelope<Value>`.
#[derive(Clone, Debug)]
pub struct Envelope {
    pub inner: hirsel_envelope::Envelope<Value>,
    /// Text the human form prints after the result as is, such as a decision's grant diff.
    pub text: Vec<String>,
    /// The command line this envelope answers, from which a refusal's rerun is named.
    pub rerun: Option<cli::CommandLine>,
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
    pub fn read(command: impl Into<Cow<'static, str>>) -> Self {
        Self {
            inner: hirsel_envelope::Envelope::read(command),
            text: Vec::new(),
            rerun: None,
        }
    }

    pub fn fail(&mut self, failure: Failure) {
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

    pub fn set_target(&mut self, value: Value) {
        self.inner.target = if value.is_null() { None } else { Some(value) };
    }

    pub fn target_mut(&mut self) -> &mut Value {
        self.inner.target.get_or_insert_with(|| json!({}))
    }

    pub fn set_operation(&mut self, value: Value) {
        self.inner.operation = if value.is_null() { None } else { Some(value) };
    }

    pub fn operation_mut(&mut self) -> &mut Value {
        self.inner.operation.get_or_insert_with(|| json!({}))
    }

    pub fn set_result(&mut self, value: Value) {
        self.inner.result = if value.is_null() { None } else { Some(value) };
    }

    pub fn result_mut(&mut self) -> &mut Value {
        self.inner.result.get_or_insert_with(|| json!({}))
    }

    pub fn result_ref(&self) -> &Value {
        static NULL: Value = Value::Null;
        self.inner.result.as_ref().unwrap_or(&NULL)
    }

    pub fn set_outcome(&mut self, kind: impl Into<String>, effect: Effect) {
        self.inner.outcome = Outcome::new(kind, effect);
    }

    pub fn render(&mut self, machine: bool) -> i32 {
        self.render_output(machine, false)
    }

    pub fn render_usage_error(&mut self, machine: bool) -> i32 {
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

    pub fn human(&self) -> String {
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

pub fn invalid(name: &str, detail: String, json: bool) -> i32 {
    let mut envelope = Envelope::read(name.to_owned());
    envelope.fail(Failure::input("arguments", detail));
    envelope.render(json)
}

pub fn invalid_parse(name: &str, error: ParseError, json: bool) -> i32 {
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

pub fn help(request: Request<HelpOption>) -> i32 {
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

pub fn schema_help(target: Option<&cli::CommandSpec>, machine: bool) -> i32 {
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

/// `edit` with the 1-based line and column of each end in `source`, and the text it replaces.
pub fn located_edit(source: &[u8], edit: hirsel_envelope::Edit) -> hirsel_envelope::Edit {
    let at = |offset: u32| {
        let before = &source[..(offset as usize).min(source.len())];
        let line = before.iter().filter(|b| **b == b'\n').count() + 1;
        let start = before
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        (
            line,
            String::from_utf8_lossy(&before[start..]).chars().count() + 1,
        )
    };
    let (line, column) = at(edit.span.start);
    let (end_line, end_column) = at(edit.span.end);
    let old = source
        .get(edit.span.start as usize..edit.span.end as usize)
        .map(|old| String::from_utf8_lossy(old).into_owned())
        .unwrap_or_default();
    hirsel_envelope::Edit {
        line: Some(line),
        column: Some(column),
        end_line: Some(end_line),
        end_column: Some(end_column),
        old,
        ..edit
    }
}
