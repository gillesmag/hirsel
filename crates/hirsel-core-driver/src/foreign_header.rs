//! FFI-3's C declaration and ABI text, derived from the checked headers.
use hirsel_code_admission::foreign_header::c_scalar;
pub(crate) use hirsel_code_admission::foreign_header::{Abi, Argument, Return};
use hirsel_core_front::{AbiParameter, AbiResult, ModuleInput, Program};
use hirsel_core_ids::{DefPath, ForeignThread};
use hirsel_core_resolve::{CorpusManifest, ModulePath, SourceId};
use std::fmt::Write;
use std::io;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Print {
    Header,
    Abi,
}

/// A foreign module's symbol prefix, thread declaration, and whether it is contained (FFI-2, FFI-10).
pub struct Manifested {
    pub prefix: String,
    pub contained: bool,
    pub thread: ForeignThread,
}

pub fn symbol_prefix<'a>(
    content: impl Iterator<Item = &'a hirsel_pkg::package_content::Content>,
    module: &DefPath,
) -> io::Result<Manifested> {
    let path = &module.0;
    let parts = module_parts(module);
    content
        .filter(|content| content.id.compiler_id() == path.package)
        .find_map(|content| content.foreign.get(&parts))
        .map(|foreign| Manifested {
            prefix: foreign.symbols.clone(),
            contained: foreign.wasm().is_some(),
            thread: foreign.thread(),
        })
        .ok_or_else(|| io::Error::other(format!("{module} is not a foreign module")))
}

fn module_parts(module: &DefPath) -> Vec<String> {
    let mut parts = module.0.modules.clone();
    parts.push(module.0.name.clone());
    parts
}

pub fn header(
    inputs: CorpusManifest,
    module: &DefPath,
    manifested: &Manifested,
    print: Print,
    paths: &crate::diagnostics::DiagnosticPaths,
) -> io::Result<String> {
    let Manifested {
        prefix,
        contained,
        thread,
    } = manifested;
    let corpus = inputs.load()?;
    let parsed = corpus.parse();
    let inputs: Vec<_> = corpus
        .manifest
        .packages
        .iter()
        .flat_map(|p| &p.sources)
        .collect();
    for ((source, output), input) in corpus.sources.iter().zip(&parsed.files).zip(&inputs) {
        if let Some(error) = &output.resource_refusal {
            return Err(io::Error::other(format!(
                "{}: {error}",
                paths.display(&source.file, input.disk_path())
            )));
        }
        if let Some(error) = output.diagnostics.first() {
            return Err(io::Error::other(format!(
                "{}: {}: {}",
                paths.render_span(
                    &source.file,
                    input.disk_path(),
                    source.text.as_bytes(),
                    error.primary
                ),
                error.rule,
                error.message,
            )));
        }
    }
    let index = corpus.index(&parsed);
    let id = index
        .module(&ModulePath {
            package: module.0.package.clone(),
            modules: module_parts(module),
        })
        .ok_or_else(|| io::Error::other(format!("{module} is outside the package closure")))?;
    let modules = corpus
        .sources
        .iter()
        .zip(parsed.files)
        .enumerate()
        .map(|(i, (source, output))| ModuleInput {
            id: index.module(&source.module).unwrap(),
            source: SourceId(i as u32),
            syntax: output.syntax.into(),
        })
        .collect::<Vec<_>>();
    let program = Program::declare(&index, &modules);
    if let Some(refusal) = program.refusals.first() {
        let site = refusal.primary;
        let at = if let Some(file) = site.source {
            let file = file.0 as usize;
            let source = &corpus.sources[file];
            let base = modules[file]
                .syntax
                .items
                .get(site.item as usize)
                .map_or(0, |item| item.file_offset);
            let span = hirsel_core_syntax::Span {
                start: base + site.span.start,
                end: base + site.span.end,
            };
            paths.render_span(
                &source.file,
                inputs[file].disk_path(),
                source.text.as_bytes(),
                span,
            )
        } else {
            module.to_string()
        };
        return Err(io::Error::other(format!(
            "{at}: {}: {}",
            refusal.rule, refusal.message
        )));
    }
    if let Some(gap) = program.gaps.first() {
        return Err(io::Error::other(gap.what));
    }
    if let Some(error) = program.resource_refusals.first() {
        return Err(io::Error::other(error.message.clone()));
    }
    let mut signatures = program
        .foreign_abi(id)
        .ok_or_else(|| io::Error::other(format!("{module} is not a checked foreign module")))?;
    signatures.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut prototypes = String::from("#include <stdint.h>\n\n");
    let mut text = String::new();
    for signature in signatures {
        let symbol = format!("{prefix}{}", signature.name);
        let mut c_params = Vec::new();
        let mut abi_params = Vec::new();
        for (name, parameter) in &signature.params {
            match parameter {
                AbiParameter::Scalar(scalar) => {
                    c_params.push(c_scalar(*scalar).into());
                    abi_params.push(scalar.name().into());
                }
                AbiParameter::List { element, mutable } => {
                    let c = c_scalar(*element);
                    if *mutable {
                        c_params.push(format!("{c} *{name}_ptr"));
                        abi_params.push(format!("mut list {}", element.name()));
                    } else {
                        c_params.push(format!("const {c} *{name}_ptr"));
                        abi_params.push(format!("list {}", element.name()));
                    }
                    // FFI-12: a contained loan passes a wasm32 element count.
                    let len = if *contained { "uint32_t" } else { "uint64_t" };
                    c_params.push(format!("{len} {name}_len"));
                }
                AbiParameter::Handle { kind, release } => {
                    c_params.push("void *".into());
                    let mode = if *release { "take" } else { "handle" };
                    abi_params.push(format!("{mode} {}", kind.definition_identity()));
                }
                AbiParameter::Dir => {
                    c_params.push(format!("int {name}_fd"));
                    c_params.push(format!("uint32_t {name}_flags"));
                    abi_params.push("dir".into());
                }
            }
        }
        if c_params.is_empty() {
            c_params.push("void".into());
        }
        let (c_result, abi_result) = match signature.result {
            AbiResult::Unit => ("void", "()".into()),
            AbiResult::Scalar(scalar) => (c_scalar(scalar), scalar.name().into()),
            AbiResult::New(kind) => ("void *", format!("new {}", kind.definition_identity())),
        };
        let mode = if *contained {
            "contained"
        } else {
            match thread {
                ForeignThread::Any => {
                    if signature.waits {
                        "waits"
                    } else {
                        "stack"
                    }
                }
                ForeignThread::Own => "own",
                ForeignThread::Initial => "initial",
            }
        };
        writeln!(prototypes, "{c_result} {symbol}({});", c_params.join(", ")).unwrap();
        writeln!(
            text,
            "{symbol} {mode} ({}) -> {abi_result}",
            abi_params.join(", ")
        )
        .unwrap();
    }
    if print == Print::Abi {
        return Ok(text);
    }
    // A C section attribute makes no Wasm custom section: the contained
    // build adds `--foreign-abi`'s text with llvm-objcopy instead (FFI-10).
    if *contained {
        return Ok(prototypes);
    }
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    // Mach-O names a section by segment and section (FFI-3).
    write!(
        prototypes,
        "\n#ifdef __APPLE__\n#define HIRSEL_ABI_SECTION \"__TEXT,__hirsel_abi\"\n#else\n#define HIRSEL_ABI_SECTION \".hirsel_abi\"\n#endif\n#define HIRSEL_ABI_TEXT \\\n    static const char hirsel_abi[sizeof(\"{escaped}\") - 1] \\\n        __attribute__((used, section(HIRSEL_ABI_SECTION))) = \"{escaped}\";\n"
    ).unwrap();
    Ok(prototypes)
}
