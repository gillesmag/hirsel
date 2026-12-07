//! Standalone definition path spelling shared by compiler requests and tape inspection.
use hirsel_core_driver::diagnostics::spelling_distance;
use hirsel_core_ids::DefPath;
use std::io;

pub fn parse(written: &str) -> Option<DefPath> {
    let path = DefPath::from_full(written)?;
    let item = &path.0;
    let major = &item.package.version;
    let component = |text: &str| {
        !text.is_empty()
            && text != "."
            && text != ".."
            && !text.contains('@')
            && !text.contains(char::is_whitespace)
            && !text.contains(char::is_control)
    };
    (hirsel_pkg::package_manifest::name::any(&item.package.name)
        && major.bytes().all(|byte| byte.is_ascii_digit())
        && major
            .parse::<u32>()
            .is_ok_and(|value| value.to_string() == *major)
        && !item.modules.is_empty()
        && item.modules.iter().all(|part| component(part))
        && component(&item.name))
    .then_some(path)
}

pub fn refusal(written: &str, candidates: impl IntoIterator<Item = DefPath>) -> io::Error {
    let unqualified = !written.contains('@');
    let relative = unqualified.then(|| written.replace('.', "/"));
    let best = candidates.into_iter().min_by_key(|path| {
        let full = path.to_string();
        let distance = match &relative {
            Some(relative) => {
                let (_, tail) = full.split_once('@').unwrap();
                let (_, tail) = tail.split_once('/').unwrap();
                spelling_distance(
                    relative,
                    if relative.contains('/') {
                        tail
                    } else {
                        &path.0.name
                    },
                )
            }
            None => spelling_distance(written, &full),
        };
        (distance, full)
    });
    let mut message = if parse(written).is_some() {
        format!("definition {written:?} not found")
    } else {
        let form = hirsel_cli_args::DEFINITION_PATH_FORM;
        format!("invalid definition path {written:?}. Expected {form}")
    };
    if let Some(path) = best {
        message.push_str(&format!("\n  did you mean `{path}`?"));
    }
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
