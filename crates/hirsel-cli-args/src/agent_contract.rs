//! The result and confirmation contract shared by registry CLI commands.

use serde_json::{Map, Value, json};
use std::{ffi::OsStr, fmt};

pub type Result<T> = std::result::Result<T, Refusal>;

#[derive(Debug)]
#[repr(i32)]
pub enum Exit {
    Internal = 1,
    Usage = 2,
    Refused = 3,
    Flag = 4,
    Transient = 5,
    Trust = 6,
    Pending = 7,
}

#[derive(Debug)]
pub struct Refusal {
    exit: Exit,
    code: &'static str,
    message: String,
    fields: Map<String, Value>,
}

impl Refusal {
    pub fn new(exit: Exit, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            exit,
            code,
            message: message.into(),
            fields: Map::new(),
        }
    }

    pub fn usage(message: impl fmt::Display) -> Self {
        Self::new(Exit::Usage, "usage", message.to_string())
    }

    pub fn internal(message: impl fmt::Display) -> Self {
        Self::new(Exit::Internal, "internal", message.to_string())
    }

    pub fn refused(code: &'static str, message: impl fmt::Display) -> Self {
        Self::new(Exit::Refused, code, message.to_string())
    }

    pub fn trust(message: impl fmt::Display) -> Self {
        Self::new(Exit::Trust, "trust", message.to_string())
    }

    pub fn retry(code: &'static str, message: impl Into<String>, retry_after: u64) -> Self {
        Self::new(Exit::Transient, code, message).field("retry_after", json!(retry_after))
    }

    pub fn field(mut self, name: &str, value: Value) -> Self {
        self.fields.insert(name.into(), value);
        self
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Refusal {}

/// A mutating command asks for consent only for the two ways to lose owner access.
pub fn confirm(yes: bool, owners: usize, removes_signing_owner: bool) -> Result<()> {
    if !yes && (owners == 1 || removes_signing_owner) {
        let message = if removes_signing_owner {
            "pass --yes to remove or demote the signing owner's grant"
        } else {
            "pass --yes to leave the scope with one owner"
        };
        return Err(Refusal::new(Exit::Flag, "needs-yes", message));
    }
    Ok(())
}

/// Registry verbs use the same exit contract even if the launcher cannot start
/// the selected compiler. The launcher accepts a toolchain selector and -C.
pub fn invocation<T: AsRef<OsStr>>(args: &[T]) -> Option<bool> {
    let mut args = args.iter().map(AsRef::as_ref).peekable();
    if args
        .peek()
        .is_some_and(|arg| arg.as_encoded_bytes().starts_with(b"+"))
    {
        args.next();
    }
    if args.peek().is_some_and(|arg| *arg == "-C") {
        args.nth(1)?;
    }
    let first = args.next()?;
    let leading_json = first == "--json";
    let name = if leading_json { args.next()? } else { first };
    is_command(name.to_str()?).then(|| {
        leading_json
            || args
                .take_while(|arg| *arg != "--")
                .any(|arg| arg == "--json")
    })
}

pub fn is_command(name: &str) -> bool {
    name == "publish" || name == "registry" || name.starts_with("registry ")
}

pub fn render(json_output: bool, result: Result<(Value, Vec<String>)>) -> i32 {
    match result {
        Ok((receipt, human)) => {
            if json_output {
                println!("{receipt}");
            } else {
                for line in human {
                    println!("{line}");
                }
            }
            0
        }
        Err(refusal) => {
            if json_output {
                let mut fields = refusal.fields;
                fields.insert("ok".into(), false.into());
                fields.insert("code".into(), refusal.code.into());
                fields.insert("message".into(), refusal.message.into());
                println!("{}", Value::Object(fields));
            } else {
                eprintln!("{refusal}");
                for (field, value) in refusal.fields {
                    if let Some(text) = value.as_str() {
                        eprintln!("  {field}: {text}");
                    } else {
                        eprintln!("  {field}: {value}");
                    }
                }
            }
            refusal.exit as i32
        }
    }
}

pub fn retry_after(value: Option<&str>) -> u64 {
    value.and_then(|text| text.parse().ok()).unwrap_or(1)
}
