use super::help_text::{children, describe_options, find, is_help};
use super::{
    Argument, CommandSchema, CommandSpec, Invocation, Kind, Multiplicity, ParseError, Positionals,
    Request, Schema,
};
use std::fmt::Write;

pub enum Action {
    Help(Option<&'static CommandSpec>),
    Version,
    Invoke(Invocation),
}

impl<T: Clone + std::fmt::Debug + Sync> CommandSchema for Schema<T> {
    fn parse(
        &self,
        command: &'static CommandSpec,
        arguments: &mut dyn Iterator<Item = String>,
    ) -> Result<Action, ParseError> {
        let name = command.name;
        let mut request = Request {
            command,
            options: Vec::new(),
            positional: None,
            arguments: Vec::new(),
            typed: Vec::new(),
        };
        let mut arguments = arguments.peekable();
        let mut once_seen = std::collections::HashSet::new();
        let mut duplicate = None;
        let mut saw_wait = false;
        while let Some(argument) = arguments.next() {
            if argument == "--" && matches!(self.positionals, Positionals::Tail) {
                request.arguments.extend(arguments);
                break;
            }
            let sql_comment = matches!(self.positionals, Positionals::Sql)
                && argument.starts_with("--")
                && argument.chars().any(char::is_whitespace)
                && request.positional.is_some()
                && request.arguments.is_empty();
            if argument.starts_with('-') && !sql_comment {
                let mut attached = None;
                let option = self
                    .options
                    .iter()
                    .find(|option| {
                        option.flag.names.contains(&argument.as_str())
                            || matches!(
                                option.kind,
                                Kind::OptionalWait(..) | Kind::OptionalMem(..) | Kind::Refuse(_)
                            ) && argument
                                .split_once('=')
                                .is_some_and(|(name, _)| option.flag.names.contains(&name))
                    })
                    .or_else(|| {
                        if argument.starts_with("--") || argument.len() <= 2 {
                            return None;
                        }
                        let prefix = argument.get(..2)?;
                        let rest = &argument[2..];
                        self.options
                            .iter()
                            .find(|option| {
                                matches!(option.kind, Kind::Value(..))
                                    && option.flag.names.contains(&prefix)
                            })
                            .inspect(|_| attached = Some(rest.to_owned()))
                    })
                    .ok_or_else(|| {
                        format!("unknown option `{argument}` for {name}; use help {name}")
                    })?;
                let mut words = vec![option.flag.names[0].to_owned()];
                let value = match &option.kind {
                    Kind::Switch(value) => value.clone(),
                    Kind::Value(metavar, parse) => {
                        let value = if let Some(value) = attached {
                            value
                        } else {
                            arguments
                                .next()
                                .filter(|value| {
                                    !value.starts_with('-')
                                        || value == "-"
                                        || value.parse::<f64>().is_ok()
                                })
                                .ok_or_else(|| format!("{argument} requires {metavar}"))?
                        };
                        words.push(value.clone());
                        parse(value)
                    }
                    Kind::OptionalWait(_, Some(erased))
                        if argument.split_once('=').is_some_and(|(_, v)| v == "erased") =>
                    {
                        words = vec![argument.clone()];
                        erased()
                    }
                    Kind::OptionalWait(parse, _) => {
                        words = vec![argument.clone()];
                        let limit = argument
                            .split_once('=')
                            .map(|(_, value)| crate::wait_duration(value))
                            .transpose()?;
                        parse(limit)
                    }
                    Kind::Help => return Ok(Action::Help(Some(command))),
                    Kind::Refuse(refusal) => return Err(ParseError::Arguments((*refusal).into())),
                    Kind::OptionalMem(_, parse) => {
                        let value = if let Some((_, value)) = argument.split_once('=') {
                            value.to_owned()
                        } else if arguments
                            .peek()
                            .is_some_and(|v| matches!(v.as_str(), "exact" | "sampled"))
                        {
                            arguments.next().unwrap()
                        } else {
                            "sampled".to_owned()
                        };
                        words.push(value.clone());
                        parse(match value.as_str() {
                            "exact" => hirsel_core_ids::prof_settings::MemMode::Exact,
                            "sampled" => hirsel_core_ids::prof_settings::MemMode::Sampled,
                            _ => {
                                return Err(ParseError::Arguments(
                                    "--mem requires exact or sampled".into(),
                                ));
                            }
                        })
                    }
                };
                let canonical = option.flag.names[0];
                saw_wait |= matches!(option.kind, Kind::OptionalWait(..));
                if option.multiplicity == Multiplicity::Once
                    && !once_seen.insert(canonical)
                    && (duplicate.is_none() || name == "op get" && canonical == "--context")
                {
                    duplicate = Some((canonical, saw_wait));
                }
                // Consumers fold last-value options in order, which also validates
                // overridden values and preserves precedence across related flags.
                if name != "login" {
                    request.typed.push((value.clone(), words));
                }
                request.options.push(value);
            } else if request.positional.is_none()
                && !matches!(self.positionals, Positionals::None | Positionals::Namespace)
            {
                request.positional = Some(argument);
            } else if matches!(self.positionals, Positionals::Many)
                || request.arguments.is_empty()
                    && matches!(
                        self.positionals,
                        Positionals::Pair | Positionals::OneOrPair | Positionals::Sql
                    )
            {
                request.arguments.push(argument);
            } else {
                return Err(format!("unexpected argument `{argument}` for {name}").into());
            }
        }
        if matches!(self.positionals, Positionals::OneOrPair) && request.positional.is_none() {
            return Err(format!("{name} requires an operand").into());
        }
        if matches!(self.positionals, Positionals::Operation) {
            let positional = request.positional.as_deref();
            match positional {
                Some(op) if op.starts_with("store/") => {
                    crate::store_request_id(op)?;
                }
                Some(op) if op.starts_with('@') && op.len() > 1 => {}
                _ => {
                    crate::operation_id(positional)?;
                }
            }
        }
        if let Some((option, wait_before_duplicate)) = duplicate {
            return Err(ParseError::Duplicate {
                option,
                positional: request.positional,
                wait: if name == "op get" {
                    saw_wait
                } else {
                    wait_before_duplicate
                },
            });
        }
        Ok(Action::Invoke((self.wrap)(request)))
    }

    fn positionals(&self) -> Positionals {
        self.positionals
    }

    fn describe(&self) -> serde_json::Value {
        use serde_json::json;
        let operands = match self.positionals {
            Positionals::Namespace => "namespace",
            Positionals::Operation => "host/CATALOG/REQUEST, store/ATTEMPT or @RECEIPT.json",
            Positionals::None => "none",
            Positionals::One => "one",
            Positionals::Pair => "pair",
            Positionals::OneOrPair => "one_or_pair",
            Positionals::Many => "many",
            Positionals::Sql => "sql",
            Positionals::Tail => "guest_tail",
        };
        json!({"options": describe_options(self.options), "operands": operands})
    }

    fn write_help(&self, out: &mut String) {
        for Argument { flag, kind, .. } in self.options {
            let metavar = match kind {
                Kind::OptionalWait(_, None) => "[=DURATION]".to_owned(),
                Kind::OptionalWait(_, Some(_)) => "[=DURATION|erased]".to_owned(),
                Kind::Refuse(_) => continue,
                Kind::Value(metavar, _) | Kind::OptionalMem(metavar, _) => format!(" {metavar}"),
                Kind::Switch(_) | Kind::Help => String::new(),
            };
            let label = format!("{}{metavar}", flag.names.join(", "));
            let mut lines = flag.description.split('\n');
            writeln!(out, "  {label:<34} {}", lines.next().unwrap()).unwrap();
            for line in lines {
                writeln!(out, "  {:34} {line}", "").unwrap();
            }
        }
    }
}
pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Action, String> {
    parse_detailed(arguments).map_err(ParseError::into_detail)
}

pub fn parse_detailed(arguments: impl IntoIterator<Item = String>) -> Result<Action, ParseError> {
    let mut arguments = arguments.into_iter().peekable();
    let Some(name) = arguments.next() else {
        return Ok(Action::Help(None));
    };
    if is_help(&name) {
        return Ok(Action::Help(None));
    }
    if name == "--version" {
        return if arguments.next().is_none() {
            Ok(Action::Version)
        } else {
            Err(ParseError::Arguments("--version takes no arguments".into()))
        };
    }
    let command = find(&name).ok_or(ParseError::UnknownCommand(name))?;
    let secret = command.name == "secret";
    let command = select(command, &mut arguments);
    if matches!(command.schema.positionals(), Positionals::Namespace) {
        let word = match arguments.peek() {
            Some(word) if !is_help(word) => word,
            _ => return Ok(Action::Help(Some(command))),
        };
        if !word.starts_with('-') {
            if secret {
                return Err(ParseError::Arguments(
                    "unknown secret command; use help secret".into(),
                ));
            }
            let path = format!("{} {word}", command.name);
            return Err(ParseError::UnknownCommand(path));
        }
    }
    let result = command.schema.parse(command, &mut arguments);
    if secret {
        return result.map_err(|_| {
            ParseError::Arguments(format!(
                "invalid arguments for {}; use help {}",
                command.name, command.name
            ))
        });
    }
    result
}

/// Consume only registered child names. A mixed command such as host or dev
/// can still parse the next word as one of its own operands.
fn select(
    mut command: &'static CommandSpec,
    arguments: &mut std::iter::Peekable<impl Iterator<Item = String>>,
) -> &'static CommandSpec {
    while let Some(word) = arguments.peek() {
        let Some((_, child)) = children(command).find(|(name, _)| word == name) else {
            break;
        };
        arguments.next();
        command = child;
    }
    command
}

pub fn command_path(args: &[String]) -> &str {
    match args.split_first() {
        Some((name, rest)) => find(name)
            .map(|command| select(command, &mut rest.iter().cloned().peekable()).name)
            .unwrap_or(name),
        None => "help",
    }
}

/// A launcher may acquire a compiler only when the command's guest boundary
/// is known. Preserve opaque OS strings in the payload passed on to exec.
pub fn requires_offline(args: &[std::ffi::OsString]) -> bool {
    let Some((first, rest)) = args.split_first() else {
        return false;
    };
    let Some(name) = first.to_str() else {
        return true;
    };
    if is_help(name) || name == "--version" {
        return false;
    }
    let Some(command) = find(name) else {
        return true;
    };
    let command = select(
        command,
        &mut rest
            .iter()
            .map_while(|s| s.to_str().map(str::to_owned))
            .peekable(),
    );
    if matches!(
        command.name,
        "toolchain show"
            | "toolchain list"
            | "toolchain gc"
            | "toolchain override set"
            | "toolchain override unset"
    ) {
        return true;
    }
    let tail = matches!(command.schema.positionals(), Positionals::Tail);
    for arg in rest {
        if arg == "--offline" || arg == "--frozen" {
            return true;
        }
        if arg == "--" {
            return !tail;
        }
    }
    matches!(command.schema.positionals(), Positionals::Namespace)
}
