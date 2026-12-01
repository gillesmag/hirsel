use hirsel_data::{Body, Descriptor, Field, Fields, Scalar, Shape};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, env, fmt::Write, fs, path::PathBuf};

const MODULES: &[(&str, &[&str], bool)] = &[
    ("pkg_v1", &["Package", "Workspace", "VectorTests"], true),
    ("registry", &["Settings"], false),
    ("user_v1", &["Config"], false),
    (
        "host_v1",
        &[
            "Admission",
            "Group",
            "Decision",
            "Network",
            "DevSession",
            "ResidentSession",
            "PackSession",
        ],
        true,
    ),
    ("exec_v1", &["Policy"], false),
    ("product_v1", &["Product"], true),
    ("toolchain_v1", &["Packages"], false),
    ("workloads_v1", &["Config"], true),
];
/// A hooked built-in root ships `rules/<module>.<Root>.witness`: the compiler
/// witness of its type and its rule image, built from the joined schema
/// source whose SHA-256 its first line records. The build runs no generator;
/// it refuses a missing, stale or orphaned artifact.
const ARTIFACT: &str = "hirsel.builtin.rules.v1";

fn main() {
    println!("cargo:rerun-if-changed=schemas");
    println!("cargo:rerun-if-changed=rules");
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let base = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("schemas");
    let grants = fs::read_to_string(base.join("grants.hirsel")).unwrap();
    let platform_schema = base.join("../../../core/programs/platform/host-settings.hirsel");
    println!("cargo:rerun-if-changed={}", platform_schema.display());
    let platform_source = fs::read_to_string(&platform_schema).unwrap();
    let registry_schema = base.join("../../../core/programs/registry/policy-schema.hirsel");
    println!("cargo:rerun-if-changed={}", registry_schema.display());
    let mut out = String::new();
    let mut entries = String::new();
    let mut catalog = Vec::new();
    let mut shipped: BTreeSet<String> = fs::read_dir(base.join("../rules"))
        .into_iter()
        .flatten()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    let mut sources = String::new();
    for &(module, roots, with_grants) in MODULES {
        let own = if module == "registry" {
            registry_schema.clone()
        } else {
            base.join(format!("{module}.hirsel"))
        };
        let mut source = fs::read_to_string(&own).unwrap();
        let mut files = vec![own];
        if module == "host_v1" {
            source.push_str(&platform_source);
            files.push(platform_schema.clone());
        }
        if with_grants {
            source.push_str(&grants);
            files.push(base.join("grants.hirsel"));
        }
        // The original files the joined source is made of, so tools show
        // and locate each declaration where it is written.
        let rows: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(i, file)| {
                let copy = format!("{module}.{i}.hirsel");
                fs::copy(file, dir.join(&copy)).unwrap();
                format!(
                    "({:?},include_str!(concat!(env!(\"OUT_DIR\"),\"/{copy}\")))",
                    file.file_name().unwrap().to_str().unwrap(),
                )
            })
            .collect();
        writeln!(sources, "{module:?}=>Some(&[{}]),", rows.join(",")).unwrap();
        writeln!(out, "pub mod {module} {{use super::*;").unwrap();
        if matches!(module, "host_v1" | "registry") {
            for decl in source
                .lines()
                .filter_map(|line| line.strip_prefix("pub const "))
            {
                let (name, value) = decl.split_once(": u64 = ").expect("host setting default");
                writeln!(
                    out,
                    "pub const {name}: u64 = {};",
                    value.parse::<u64>().unwrap()
                )
                .unwrap();
            }
        }
        let source_digest: String = Sha256::digest(source.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut seen = BTreeSet::new();
        for &name in roots {
            catalog.push(format!("<{module}::{name} as Config>::schema()"));
            let schema = Descriptor::lower(module, &source, name)
                .unwrap_or_else(|e| panic!("{module}.{name}: {e}"));
            let file = format!("{module}.{name}.json");
            fs::write(dir.join(&file), schema.bytes()).unwrap();
            let artifact = base.join(format!("../rules/{module}.{name}.witness"));
            shipped.remove(&format!("{module}.{name}.witness"));
            let hooked = match (schema.hooked(), fs::read(&artifact)) {
                (None, _) => false,
                (Some(_), Ok(bytes)) => {
                    let (witness, image) = open_artifact(&bytes, &source_digest).unwrap_or_else(|e| {
                        panic!("{}: {e}; rebuild it from `CheckProduct::witness_artifact` of a function returning the witness of {module}.{name}", artifact.display())
                    });
                    fs::write(dir.join(format!("{file}.witness")), witness).unwrap();
                    fs::write(dir.join(format!("{file}.rules")), image).unwrap();
                    true
                }
                (Some(n), Err(_)) => panic!(
                    "{module}.{name}: {} declares a validation hook but {} is missing; build it from `CheckProduct::witness_artifact` of a function returning the witness of {module}.{name}",
                    n.name,
                    artifact.display()
                ),
            };
            let load = if hooked {
                format!(
                    "Descriptor::validated(include_bytes!(concat!(env!(\"OUT_DIR\"),\"/{file}.witness\")),include_bytes!(concat!(env!(\"OUT_DIR\"),\"/{file}.rules\")).to_vec())"
                )
            } else {
                format!(
                    "Descriptor::embedded(include_bytes!(concat!(env!(\"OUT_DIR\"),\"/{file}\")),{:?})",
                    schema.digest()
                )
            };
            for nominal in schema.types() {
                if !seen.insert(nominal.name.clone()) {
                    continue;
                }
                let n = &nominal.name;
                match &nominal.body {
                    Body::Record(fields) => {
                        let decl = field_decls(&schema, fields, true);
                        let values = field_values(&schema, fields);
                        writeln!(out,"#[derive(Clone,Debug,PartialEq)] pub struct {n} {{{decl}}}
                            impl {n} {{pub(super) fn project(v:&Value)->Option<Self>{{ Some(Self{{{values}}}) }} }}").unwrap()
                    }
                    Body::Sum(cases) => {
                        let mut decl = String::new();
                        let mut arms = String::new();
                        for case in cases {
                            let c = &case.name;
                            let (d, v) = match &case.fields {
                                Fields::Positional(types) if types.is_empty() => {
                                    (String::new(), String::new())
                                }
                                Fields::Positional(types) => {
                                    let decl = types
                                        .iter()
                                        .map(|t| rust_type(&schema, t))
                                        .collect::<Vec<_>>()
                                        .join(",");
                                    let vals = types
                                        .iter()
                                        .enumerate()
                                        .map(|(i, t)| {
                                            format!(
                                                "{}?",
                                                project(&schema, t, &format!("p.get({i})?"))
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                        .join(",");
                                    (format!("({decl})"), format!("({vals})"))
                                }
                                Fields::Labelled(fields) => (
                                    format!("{{{}}}", field_decls(&schema, fields, false)),
                                    format!("{{{}}}", field_values(&schema, fields)),
                                ),
                            };
                            writeln!(decl, "{c}{d},").unwrap();
                            writeln!(arms, "{c:?}=>Self::{c}{v},").unwrap();
                        }
                        writeln!(out,"#[derive(Clone,Debug,PartialEq)] pub enum {n} {{{decl}}}
                            impl {n} {{fn project(v:&Value)->Option<Self>{{ let v_case=v.get(\"case\")?.as_str()?; let p=v.get(\"fields\")?; let v=p;
                            let _=v; Some(match v_case {{ {arms} _=>return None }}) }} }}").unwrap();
                    }
                }
            }
            writeln!(
                out,
                "impl crate::Config for {name} {{
                fn schema()->&'static Descriptor {{
                    static S:std::sync::OnceLock<Descriptor>=std::sync::OnceLock::new();
                    S.get_or_init(||{load}.unwrap())
                }}
                fn from_value(v:&Value)->Option<Self>{{Self::project(v)}}
            }}"
            )
            .unwrap();
            writeln!(
                entries,
                "\"{module}.{name}\"=>Some(<{module}::{name} as Config>::schema()),"
            )
            .unwrap();
        }
        out.push_str("}\n");
    }
    writeln!(
        out,
        "pub fn schema(root:&str)->Option<&'static Descriptor>{{match root{{{entries}_=>None}}}}"
    )
    .unwrap();
    writeln!(
        out,
        "pub fn catalog() -> Vec<&'static Descriptor> {{ vec![{}] }}",
        catalog.join(",")
    )
    .unwrap();
    writeln!(
        out,
        "/// The schema files built-in `module` is joined from: each file's name and text.\npub fn schema_sources(module:&str)->Option<&'static [(&'static str,&'static str)]>{{match module{{{sources}_=>None}}}}"
    )
    .unwrap();
    if let Some(orphan) = shipped.first() {
        panic!("rules/{orphan} belongs to no hooked built-in root; delete it");
    }
    fs::write(dir.join("schemas.rs"), out).unwrap();
}

/// The witness and rule image of an artifact built from `source_digest`.
fn open_artifact<'a>(bytes: &'a [u8], source_digest: &str) -> Result<(&'a [u8], &'a [u8]), String> {
    let mut rest = bytes;
    let mut line = || -> Result<&str, String> {
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or("truncated header")?;
        let text = std::str::from_utf8(&rest[..end]).map_err(|_| "header is not UTF-8")?;
        rest = &rest[end + 1..];
        Ok(text)
    };
    if line()? != ARTIFACT {
        return Err(format!("not a {ARTIFACT} artifact"));
    }
    let digest = line()?
        .strip_prefix("source ")
        .ok_or("no source line")?
        .to_owned();
    let len: usize = line()?
        .strip_prefix("witness ")
        .and_then(|n| n.parse().ok())
        .ok_or("no witness line")?;
    if digest != source_digest {
        return Err(format!(
            "built from source {digest}, but the schema source is now {source_digest}"
        ));
    }
    if len > rest.len() {
        return Err("truncated witness".into());
    }
    Ok(rest.split_at(len))
}
fn field_decls(schema: &Descriptor, fields: &[Field], public: bool) -> String {
    fields
        .iter()
        .map(|f| {
            format!(
                "{} r#{}:{},",
                if public { "pub" } else { "" },
                f.name,
                rust_type(schema, &f.shape)
            )
        })
        .collect()
}
fn field_values(schema: &Descriptor, fields: &[Field]) -> String {
    fields
        .iter()
        .map(|f| {
            format!(
                "r#{}:{}?,",
                f.name,
                project(schema, &f.shape, &format!("v.get({:?})?", f.name))
            )
        })
        .collect()
}
fn rust_type(s: &Descriptor, t: &Shape) -> String {
    match t {
        Shape::Scalar(Scalar::Bytes) => "Vec<u8>".into(),
        Shape::Scalar(n) => n.name().into(),
        Shape::Unit => "()".into(),
        Shape::Named(i) => s.types()[*i].name.clone(),
        Shape::List(v) => format!("Vec<{}>", rust_type(s, v)),
        Shape::Map(v) => format!("Vec<(String,{})>", rust_type(s, v)),
        Shape::Option(v) => format!("Option<{}>", rust_type(s, v)),
        Shape::Tuple(ts) => format!(
            "({})",
            ts.iter()
                .map(|t| format!("{},", rust_type(s, t)))
                .collect::<String>()
        ),
    }
}
fn project(s: &Descriptor, t: &Shape, v: &str) -> String {
    match t {
        Shape::Scalar(Scalar::U64 | Scalar::I64 | Scalar::F32 | Scalar::F64) => {
            format!("{v}.as_str()?.parse().ok()")
        }
        Shape::Scalar(Scalar::String) => format!("{v}.as_str().map(str::to_owned)"),
        Shape::Scalar(Scalar::Bytes) => format!("sequence({v},|x|x.as_u64()?.try_into().ok())"),
        Shape::Scalar(Scalar::Bool) => format!("{v}.as_bool()"),
        Shape::Scalar(Scalar::Char) => format!("{v}.as_str()?.chars().next()"),
        Shape::Scalar(Scalar::U8 | Scalar::U16 | Scalar::U32) => {
            format!("{v}.as_u64()?.try_into().ok()")
        }
        Shape::Scalar(_) => format!("{v}.as_i64()?.try_into().ok()"),
        Shape::Unit => format!("{v}.is_null().then_some(())"),
        Shape::Named(i) => format!("{}::project({v})", s.types()[*i].name),
        Shape::List(k) | Shape::Map(k) | Shape::Option(k) => {
            let f = match t {
                Shape::List(_) => "sequence",
                Shape::Map(_) => "pairs",
                _ => "optional",
            };
            format!("{f}({v},|x|{})", project(s, k, "x"))
        }
        Shape::Tuple(ts) => format!(
            "Some(({}))",
            ts.iter()
                .enumerate()
                .map(|(i, t)| format!("{}?,", project(s, t, &format!("{v}.get({i})?"))))
                .collect::<String>()
        ),
    }
}
