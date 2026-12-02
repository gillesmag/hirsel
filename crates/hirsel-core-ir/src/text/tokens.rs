//! The text form's tokens: words, punctuation and quoted strings.
use hirsel_core_ids::DefPath;

pub(super) fn tokens(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == ';' {
            break;
        } else if c == '"' {
            chars.next();
            let mut s = String::from("\"");
            loop {
                match chars.next() {
                    Some('\\') => s.push(chars.next().ok_or("unterminated escape")?),
                    Some('"') => break,
                    Some(c) => s.push(c),
                    None => return Err("unterminated string".into()),
                }
            }
            out.push(s);
        } else if "()[],:=&".contains(c) {
            chars.next();
            out.push(c.to_string());
        } else if c == '-' && chars.clone().nth(1) == Some('>') {
            chars.next();
            chars.next();
            out.push("->".into());
        } else {
            let mut w = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || "()[],:=&;\"".contains(c) {
                    break;
                }
                w.push(c);
                chars.next();
            }
            out.push(w);
        }
    }
    Ok(out)
}

/// A definition path as one token: `rotate$callable[fn(..) -> ..]` names hold
/// the tokenizer's punctuation and spaces, so they print quoted.
pub(super) fn def_path(p: &DefPath) -> String {
    let text = p.to_string();
    if text
        .chars()
        .any(|c| c.is_whitespace() || "()[],:=&;\"".contains(c))
    {
        super::quote(&text)
    } else {
        text
    }
}
