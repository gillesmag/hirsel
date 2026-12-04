//! CLI definition selectors and spelling suggestions from their resolved inputs.
use hirsel_core_driver::{CheckRequest, CoreImage, LibraryInput, diagnostics::spelling_distance};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::{CorpusManifest, NameIndex, codec_derive, parse_module};
use hirsel_core_syntax::Symbols;
use std::{io, sync::Arc};

pub(crate) fn parse(written: &str) -> Option<DefPath> {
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

pub(crate) fn refusal(written: &str, candidates: impl IntoIterator<Item = DefPath>) -> io::Error {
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

pub(crate) fn resolve_product(written: &str, image: &CoreImage) -> io::Result<DefPath> {
    if let Some(path) = parse(written)
        && image.resolve_name(&path)?.is_some()
    {
        return Ok(path);
    }
    let index = image.overlay_index(&CorpusManifest {
        core: hirsel_core_driver::package("core"),
        packages: Vec::new(),
    })?;
    let candidates = index
        .definitions()
        .filter(|(_, definition)| definition.visibility.is_public())
        .map(|(id, _)| index.definition_path(id));
    Err(refusal(written, candidates))
}

pub(crate) fn resolve_request(
    request: &mut CheckRequest,
    entry: Option<String>,
    exact: Vec<String>,
) -> io::Result<Vec<DefPath>> {
    if entry.is_some() || !exact.is_empty() {
        request.capture_sources()?;
    }
    if let Some(written) = entry {
        request.entry = Some(resolve(&written, request)?);
    }
    exact
        .iter()
        .map(|written| resolve(written, request))
        .collect()
}

pub(crate) fn resolve(written: &str, request: &CheckRequest) -> io::Result<DefPath> {
    // Resolve a well-formed selector using just its module. Only a refusal
    // needs the rest of the graph to rank candidates.
    if let Some(path) = parse(written) {
        let index = source_index(request, Some(&path))?;
        if let Some(module) = index.module_at(&path.0.package, &path.0.modules)
            && index.definitions().any(|(id, definition)| {
                definition.site.module == module && index.definition_path(id) == path
            })
        {
            return Ok(path);
        }
    }
    let index = source_index(request, None)?;
    Err(refusal(
        written,
        index.definitions().map(|(id, _)| index.definition_path(id)),
    ))
}

fn source_index(request: &CheckRequest, only: Option<&DefPath>) -> io::Result<NameIndex> {
    let inputs = &request.inputs;
    let has_std = inputs.has_std();
    let mut index = match &request.library {
        LibraryInput::Image(image) | LibraryInput::ReachableImage(image) => {
            image.overlay_index(inputs)?
        }
        _ => NameIndex::new(Arc::new(Symbols::default())),
    };
    let mut symbols = index.symbols.as_ref().clone();
    let mut parsed = Vec::new();
    for package in &inputs.packages {
        package.intern(&mut symbols);
        for source in &package.sources {
            if only.is_some_and(|path| {
                path.0.package != package.package || path.0.modules != source.modules
            }) {
                continue;
            }
            let derive = codec_derive(&package.package, &source.modules, has_std);
            let parsed_source = parse_module(
                &source.read()?,
                source.mode(),
                &mut symbols,
                derive.as_ref(),
            );
            parsed.push((&package.package, &source.modules, parsed_source));
        }
    }
    index.symbols = Arc::new(symbols);
    if !matches!(
        request.library,
        LibraryInput::Image(_) | LibraryInput::ReachableImage(_)
    ) {
        index.add_manifests(&inputs.packages)?;
    }
    for (package, modules, parsed) in parsed {
        let module = index
            .module_at(package, modules)
            .expect("a declared source module");
        let occurrence = index.add_source();
        for (ordinal, item) in parsed.syntax.items().enumerate() {
            index.index_item(module, occurrence, ordinal as u32, item);
        }
    }
    Ok(index)
}
