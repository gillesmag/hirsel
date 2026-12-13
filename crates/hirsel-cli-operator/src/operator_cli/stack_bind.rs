use super::{Error, parse_root};
use hirsel_cli_args::{Request, StackBindOption};
use hirsel_config_schema::{
    Config, Limits,
    PathPart::{Field, Index},
    pkg_v1::Stack,
    read_bounded,
};
use hirsel_core_syntax::{ParseMode, format_generated};
use std::{collections::BTreeMap, fs::File, path::Path};

pub fn stack_bind(request: Request<StackBindOption>) -> Result<(), Error> {
    let path = Path::new(
        request
            .positional
            .as_deref()
            .ok_or("stack bind requires FILE")?,
    );
    let mut recipes = BTreeMap::new();
    let mut output = None;
    for option in &request.options {
        match option {
            StackBindOption::MemberRecipe(binding) => {
                let (name, hash) = binding
                    .split_once('=')
                    .filter(|(name, _)| !name.is_empty())
                    .ok_or("--recipe requires MEMBER=HASH")?;
                parse_root(hash).map_err(|why| format!("{name}: {why}"))?;
                if recipes.insert(name, hash).is_some() {
                    return Err(format!("duplicate recipe binding for {name}").into());
                }
            }
            StackBindOption::Output(file) => output = Some(Path::new(file)),
        }
    }

    let bytes = File::open(path)
        .and_then(read_bounded)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let document = hirsel_data::decode(&bytes, &[Stack::schema()], Limits::default())
        .map_err(|report| report.render(Some(path), &bytes))?;
    let stack = Stack::from_value(&document.value).expect("checked stack");
    let syntax = document.syntax();
    let mut missing = Vec::new();
    let mut text = String::with_capacity(bytes.len());
    let mut cursor = 0;
    for (i, (name, member)) in stack.members.iter().enumerate() {
        let binding = recipes.remove(name.as_str());
        if member.recipe.is_none() {
            if binding.is_some() {
                return Err(format!("stack member {name} has no declared recipe").into());
            }
            continue;
        }
        let Some(hash) = binding else {
            missing.push(name.as_str());
            continue;
        };
        // Map entries retain document order. Replace only the string token so
        // grouping parentheses and comments inside Some survive the edit.
        let span = document
            .literal_span(&[
                Field("members".into()),
                Index(i),
                Field("recipe".into()),
                Index(0),
            ])
            .expect("written recipe payload");
        let tokens = &syntax.tree.tokens;
        let start = tokens.partition_point(|token| token.span.start < span.start);
        let literal = tokens[start..]
            .iter()
            .take_while(|token| token.span.end <= span.end)
            .find(|token| token.kind.is_string_literal())
            .expect("checked recipe string");
        text.push_str(&syntax.source[cursor..literal.span.start as usize]);
        text.push('"');
        text.push_str(hash);
        text.push('"');
        cursor = literal.span.end as usize;
    }
    if let Some(name) = recipes.keys().next() {
        return Err(format!("unknown stack member {name}").into());
    }
    if !missing.is_empty() {
        return Err(format!("missing recipe bindings for {}", missing.join(", ")).into());
    }
    text.push_str(&syntax.source[cursor..]);
    let formatted = format_generated("stack.hcfg", &text, ParseMode::Data)?;
    Stack::read(formatted.as_bytes(), Limits::default())
        .map_err(|report| report.render(output, formatted.as_bytes()))?;
    if let Some(path) = output {
        hirsel_pkg::fs::atomic_write(path, formatted.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    } else {
        print!("{formatted}");
    }
    Ok(())
}
