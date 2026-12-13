use super::library::PackageFacts;
use super::{
    ALLOWLISTED_GUIDES, DOCS_CORPUS_SCHEMA, DocDocument, DocKind, DocsIndex, DocsSectionData,
    IndexRecord, ZSTD_LEVEL, extract_keywords, parse_headings, store, summarize_markdown,
    truncate_chars,
};
use hirsel_config_schema::install_layout;
use hirsel_core_driver::diagnostics::interface::{Interface, unfiltered_interface};
use hirsel_core_driver::{CheckProduct, CheckRequest, Driver, package};
use hirsel_core_ids::CompilerIdentity;
use hirsel_distribution::{
    Digest, Tag,
    statements::{
        DOCS_MAX_ENTRY_BYTES, DOCS_MAX_TOTAL_BYTES, DocsBlob, DocsManifest, DocsSection,
        ENVELOPE_LIMIT, Trust, sign_docs_manifest,
    },
};
use hirsel_pkg::installed::InstalledPackages;
use hirsel_pkg::package_content::PackageArchive;
use hirsel_pkg::package_dir::PackageDir;
use ring::signature::Ed25519KeyPair;
use serde_json::Value;
use std::collections::BTreeMap;
use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ProduceOptions {
    pub prefix: PathBuf,
    pub source_root: PathBuf,
    pub tag: Tag,
    pub commit: String,
    pub sign_key: Option<PathBuf>,
    pub trust_root: Option<PathBuf>,
    pub trust_keys: Option<PathBuf>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ProduceSummary {
    pub docs_dir: String,
    pub manifest_path: String,
    pub signed: bool,
    pub tag: String,
    pub compiler_sha256: String,
    pub records: usize,
    pub compressed_bytes: u64,
    pub uncompressed_bytes: u64,
}

pub(crate) fn run_cli(compiler: CompilerIdentity, args: &[String]) -> Result<(), Box<dyn Error>> {
    let options = parse_args(args)?;
    let summary = produce(compiler, &options)?;
    println!("{}", serde_json::to_string(&summary)?);
    Ok(())
}

fn parse_args(args: &[String]) -> Result<ProduceOptions, Box<dyn Error>> {
    let Some((prefix, rest)) = args.split_first() else {
        return Err(
            "usage: hirsel toolchain-docs PREFIX --source-root DIR --tag TAG --commit SHA [--sign-key DER [--trust-root PUB --trust-keys JSON]]"
                .into(),
        );
    };
    let mut source_root = None;
    let mut tag = None;
    let mut commit = None;
    let mut sign_key = None;
    let mut trust_root = None;
    let mut trust_keys = None;
    let mut i = 0;
    while i < rest.len() {
        let flag = rest[i].as_str();
        let value = rest
            .get(i + 1)
            .ok_or_else(|| format!("toolchain-docs: {flag} requires a value"))?;
        match flag {
            "--source-root" => source_root = Some(PathBuf::from(value)),
            "--tag" => tag = Some(value.clone()),
            "--commit" => commit = Some(value.clone()),
            "--sign-key" => sign_key = Some(PathBuf::from(value)),
            "--trust-root" => trust_root = Some(PathBuf::from(value)),
            "--trust-keys" => trust_keys = Some(PathBuf::from(value)),
            other => return Err(format!("toolchain-docs: unknown flag {other}").into()),
        }
        i += 2;
    }
    let source_root = source_root.ok_or("toolchain-docs requires --source-root DIR")?;
    let tag_raw = tag.ok_or("toolchain-docs requires --tag TAG")?;
    let tag = Tag::try_from(tag_raw)?;
    let commit = commit.ok_or("toolchain-docs requires --commit SHA")?;
    Ok(ProduceOptions {
        prefix: PathBuf::from(prefix),
        source_root,
        tag,
        commit,
        sign_key,
        trust_root,
        trust_keys,
    })
}

pub fn produce(
    compiler: CompilerIdentity,
    options: &ProduceOptions,
) -> Result<ProduceSummary, Box<dyn Error>> {
    let hirsel_bin = options.prefix.join("hirsel");
    if !hirsel_bin.is_file() {
        return Err(format!(
            "toolchain-docs: missing compiler executable at {}",
            hirsel_bin.display()
        )
        .into());
    }
    let compiler_sha256 = store::sha256_file(&hirsel_bin)?;

    let mut index_records = Vec::new();
    let guides_docs = collect_guides(&options.source_root, &mut index_records)?;
    let specs_docs = collect_specs(&options.source_root, &mut index_records)?;
    let rules_docs = collect_rules(&options.tag, &mut index_records);
    let mut libraries = BTreeMap::new();
    let (symbols_docs, mut interfaces) = collect_symbols(
        compiler,
        &options.prefix,
        &options.source_root,
        &mut index_records,
        &mut libraries,
    )?;

    let section_inputs = [
        ("guides", "Guides & Specifications", guides_docs),
        ("specs", "Language & System Specs", specs_docs),
        ("rules", "Diagnostic Rules & Settings", rules_docs),
        ("symbols", "Built-in & Toolchain Symbols", symbols_docs),
    ];

    let index_doc = DocsIndex {
        schema: DOCS_CORPUS_SCHEMA,
        release: options.tag.canonical().to_owned(),
        commit: options.commit.clone(),
        records: index_records,
        libraries,
    };
    let index_raw = serde_json::to_vec(&index_doc)?;
    let index_zst = hirsel_zstd::encode(&index_raw, ZSTD_LEVEL)?;
    let index_blob = DocsBlob {
        path: "index.zst".into(),
        sha256: Digest::of(&index_zst),
        compressed_bytes: index_zst.len() as u64,
        uncompressed_bytes: index_raw.len() as u64,
    };

    let mut manifest_sections = Vec::new();
    let mut section_blobs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total_compressed = index_blob.compressed_bytes;
    let mut total_uncompressed = index_blob.uncompressed_bytes;

    for (id, title, documents) in section_inputs {
        let payload = DocsSectionData {
            schema: DOCS_CORPUS_SCHEMA,
            section: id.to_owned(),
            documents,
            interfaces: if id == "symbols" {
                std::mem::take(&mut interfaces)
            } else {
                BTreeMap::new()
            },
        };
        let raw = serde_json::to_vec(&payload)?;
        let zst = hirsel_zstd::encode(&raw, ZSTD_LEVEL)?;
        let path = format!("sections/{id}.zst");
        let blob = DocsBlob {
            path: path.clone(),
            sha256: Digest::of(&zst),
            compressed_bytes: zst.len() as u64,
            uncompressed_bytes: raw.len() as u64,
        };
        total_compressed += blob.compressed_bytes;
        total_uncompressed += blob.uncompressed_bytes;
        manifest_sections.push(DocsSection {
            id: id.to_owned(),
            title: title.to_owned(),
            blob,
        });
        section_blobs.push((path, zst));
    }

    let manifest = DocsManifest {
        schema: 1,
        tag: options.tag.clone(),
        commit: options.commit.clone(),
        compiler_sha256,
        index: index_blob,
        sections: manifest_sections,
        max_entry_bytes: DOCS_MAX_ENTRY_BYTES,
        max_total_bytes: DOCS_MAX_TOTAL_BYTES,
    };
    manifest.validate()?;
    let manifest_payload = serde_json::to_vec(&manifest)?;

    let share_hirsel = options.prefix.join("share/hirsel");
    fs::create_dir_all(&share_hirsel)?;
    let staging = tempfile::Builder::new()
        .prefix(".docs-stage-")
        .tempdir_in(&share_hirsel)?;
    fs::create_dir_all(staging.path().join("sections"))?;
    write_file_strict(&staging.path().join("index.zst"), &index_zst)?;
    for (rel, bytes) in &section_blobs {
        write_file_strict(&staging.path().join(rel), bytes)?;
    }

    let (manifest_name, signed) = if let Some(key_path) = &options.sign_key {
        let trust = load_trust(options.trust_root.as_deref(), options.trust_keys.as_deref())?;
        let key = load_private_key(key_path)?;
        let signed_envelope = sign_docs_manifest(&trust, &key, &manifest_payload)?;
        write_file_strict(&staging.path().join("manifest.v1"), &signed_envelope)?;
        let verified = store::VerifiedSidecar::open_verified(
            staging.path(),
            &options.tag,
            compiler_sha256,
            &trust,
        )?;
        let _ = verified.load_index()?;
        ("manifest.v1", true)
    } else {
        write_file_strict(
            &staging.path().join("manifest.payload.json"),
            &manifest_payload,
        )?;
        ("manifest.payload.json", false)
    };

    let final_dir = share_hirsel.join("docs");
    if final_dir.exists() {
        fs::remove_dir_all(&final_dir)?;
    }
    hirsel_durable_publish::durable_publish(staging.path(), &final_dir)?;

    Ok(ProduceSummary {
        docs_dir: final_dir.display().to_string(),
        manifest_path: final_dir.join(manifest_name).display().to_string(),
        signed,
        tag: options.tag.canonical().to_owned(),
        compiler_sha256: compiler_sha256.to_string(),
        records: index_doc.records.len(),
        compressed_bytes: total_compressed,
        uncompressed_bytes: total_uncompressed,
    })
}

fn write_file_strict(path: &Path, bytes: &[u8]) -> Result<(), Box<dyn Error>> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn load_trust(root: Option<&Path>, keys: Option<&Path>) -> Result<Trust, Box<dyn Error>> {
    match (root, keys) {
        (Some(root_path), Some(keys_path)) => {
            let root_bytes = read_bounded(root_path, 32)?;
            let public: [u8; 32] = root_bytes
                .try_into()
                .map_err(|_| "trust root must be a 32-byte raw Ed25519 public key")?;
            let keys_bytes = read_bounded(keys_path, ENVELOPE_LIMIT as u64)?;
            Ok(Trust::update(&public, &keys_bytes, 0)?)
        }
        (None, None) => Ok(hirsel_distribution::launcher::embedded_release_trust()?),
        _ => Err("toolchain-docs: --trust-root and --trust-keys must be provided together".into()),
    }
}

fn load_private_key(path: &Path) -> Result<Ed25519KeyPair, Box<dyn Error>> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > 1024 {
        return Err(
            "signing key must be an owner-only (0600) PKCS#8 DER file <= 1024 bytes".into(),
        );
    }
    let mut der = Vec::new();
    file.take(1025).read_to_end(&mut der)?;
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der)
        .map_err(|_| "invalid Ed25519 PKCS#8 signing key".into())
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} exceeds size limit of {limit} bytes", path.display()).into());
    }
    Ok(bytes)
}

fn collect_guides(
    source_root: &Path,
    index: &mut Vec<IndexRecord>,
) -> Result<Vec<DocDocument>, Box<dyn Error>> {
    let mut docs = Vec::new();
    for &(id, title, rel_path, dump_path) in ALLOWLISTED_GUIDES {
        let full = source_root.join(rel_path);
        if !full.is_file() {
            continue;
        }
        let text = fs::read_to_string(&full)?;
        let headings = parse_headings(&text);
        let summary = summarize_markdown(&text, title);
        let heading_titles: Vec<&str> = headings.iter().map(|h| h.title.as_str()).collect();
        let mut kw_parts = vec![id, title, summary.as_str()];
        kw_parts.extend(heading_titles.iter().copied());
        let keywords = extract_keywords(&kw_parts, 48);

        index.push(IndexRecord {
            id: id.to_owned(),
            section: "guides".into(),
            kind: DocKind::Guide,
            title: title.to_owned(),
            summary,
            source_path: rel_path.to_owned(),
            dump_path: dump_path.to_owned(),
            package: None,
            signature: None,
            headings: headings.clone(),
            keywords,
        });
        docs.push(DocDocument {
            id: id.to_owned(),
            title: title.to_owned(),
            kind: DocKind::Guide,
            source_path: rel_path.to_owned(),
            dump_path: dump_path.to_owned(),
            text,
            headings,
        });
    }
    if docs.is_empty() {
        return Err(format!(
            "toolchain-docs: no allowlisted guides found under {}",
            source_root.display()
        )
        .into());
    }
    Ok(docs)
}

fn collect_specs(
    source_root: &Path,
    index: &mut Vec<IndexRecord>,
) -> Result<Vec<DocDocument>, Box<dyn Error>> {
    let spec_dir = source_root.join("docs/spec");
    if !spec_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&spec_dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_file()
            && path.extension().is_some_and(|ext| ext == "md")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            files.push((stem.to_owned(), path));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut docs = Vec::new();
    for (stem, path) in files {
        let slug = stem.to_ascii_lowercase();
        let id = format!("spec/{slug}");
        let rel_path = format!("docs/spec/{stem}.md");
        let dump_path = format!("specs/{slug}.md");
        let text = fs::read_to_string(&path)?;
        let headings = parse_headings(&text);
        let title = headings
            .first()
            .filter(|h| h.level == 1)
            .map_or_else(|| format!("Hirsel Spec: {stem}"), |h| h.title.clone());
        let summary = summarize_markdown(&text, &title);
        let heading_titles: Vec<&str> = headings.iter().map(|h| h.title.as_str()).collect();
        let mut kw_parts = vec![id.as_str(), title.as_str(), summary.as_str()];
        kw_parts.extend(heading_titles.iter().copied());
        let keywords = extract_keywords(&kw_parts, 48);

        index.push(IndexRecord {
            id: id.clone(),
            section: "specs".into(),
            kind: DocKind::Spec,
            title: title.clone(),
            summary,
            source_path: rel_path.clone(),
            dump_path: dump_path.clone(),
            package: None,
            signature: None,
            headings: headings.clone(),
            keywords,
        });
        docs.push(DocDocument {
            id,
            title,
            kind: DocKind::Spec,
            source_path: rel_path,
            dump_path,
            text,
            headings,
        });
    }
    Ok(docs)
}

fn collect_rules(tag: &Tag, index: &mut Vec<IndexRecord>) -> Vec<DocDocument> {
    let mut docs = Vec::new();
    for rule in hirsel_core_diag::rules() {
        let id = format!("rule/{}", rule.id);
        let dump_path = format!("rules/{}.md", rule.id);
        let mut body = format!(
            "# {}: {}\n\n{}\n\nSpec: `{}#{}`\nRelease: `{}`\n",
            rule.id,
            rule.title,
            rule.statement,
            rule.spec_file,
            rule.anchor,
            tag.canonical()
        );
        if let Some(example) = hirsel_core_diag::example(rule.id) {
            body.push_str(&format!(
                "\n## Example (`{}`)\n\n```hirsel\n{}\n```\n\nAsserted refusals:\n\n{}\n",
                example.path,
                example.source.trim_end(),
                example.assertions.join("\n")
            ));
        }
        let headings = parse_headings(&body);
        let title = format!("{}: {}", rule.id, rule.title);
        let summary = truncate_chars(rule.statement, 220);
        let keywords = extract_keywords(&[rule.id, rule.title, rule.statement, rule.spec_file], 32);
        index.push(IndexRecord {
            id: id.clone(),
            section: "rules".into(),
            kind: DocKind::Rule,
            title: title.clone(),
            summary,
            source_path: format!("{}#{}", rule.spec_file, rule.anchor),
            dump_path: dump_path.clone(),
            package: None,
            signature: None,
            headings: headings.clone(),
            keywords,
        });
        docs.push(DocDocument {
            id,
            title,
            kind: DocKind::Rule,
            source_path: format!("{}#{}", rule.spec_file, rule.anchor),
            dump_path,
            text: body,
            headings,
        });
    }

    let launch_ref = crate::launch_settings::reference();
    let headings = parse_headings(&launch_ref);
    let title = "Launch Settings Reference".to_owned();
    let summary = summarize_markdown(&launch_ref, &title);
    let keywords = extract_keywords(&["launch", "settings", "hirsel.hcfg", &summary], 32);
    index.push(IndexRecord {
        id: "config/launch-settings".into(),
        section: "rules".into(),
        kind: DocKind::Config,
        title: title.clone(),
        summary,
        source_path: "docs/launch-settings.md".into(),
        dump_path: "config/launch-settings.md".into(),
        package: None,
        signature: None,
        headings: headings.clone(),
        keywords,
    });
    docs.push(DocDocument {
        id: "config/launch-settings".into(),
        title,
        kind: DocKind::Config,
        source_path: "docs/launch-settings.md".into(),
        dump_path: "config/launch-settings.md".into(),
        text: launch_ref,
        headings,
    });
    docs
}

type SymbolSection = (Vec<DocDocument>, BTreeMap<String, Value>);

fn collect_symbols(
    compiler: CompilerIdentity,
    prefix: &Path,
    source_root: &Path,
    index: &mut Vec<IndexRecord>,
    facts: &mut BTreeMap<String, PackageFacts>,
) -> Result<SymbolSection, Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let store_path = scratch.path().join("store");
    let lib_root = source_root.join("core");
    let libraries = lib_root.is_dir().then_some(lib_root.as_path());

    let mut driver = Driver::new(compiler);
    let mut docs = Vec::new();
    let mut interfaces = BTreeMap::new();

    let lib_req = CheckRequest::library_request(libraries, &store_path)?;
    let lib_product = driver.check_for_library_docs(lib_req)?;
    for pkg_name in ["core", "std"] {
        let iface = unfiltered_interface(&lib_product, package(pkg_name))?;
        let dependencies = if pkg_name == "std" {
            vec!["core@1".into()]
        } else {
            vec![]
        };
        let version = format!("{}.0.0", iface.package.version);
        let key = record_interface(
            &lib_product,
            &iface,
            version,
            dependencies,
            facts,
            &mut interfaces,
        )?;
        emit_interface(&iface, &key, index, &mut docs);
    }

    let packages_dir = prefix.join(install_layout::PACKAGES);
    if packages_dir.is_dir() {
        let mut archives: Vec<PathBuf> = fs::read_dir(&packages_dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "hpkg"))
            .collect();
        archives.sort();
        let installed_cache = packages_dir.clone();
        for archive_path in archives {
            let archive = PackageArchive::open(&archive_path, true)?;
            let mut app = PackageDir::from_archive(&archive, || {
                Ok(Some(InstalledPackages(installed_cache.clone())))
            })?;
            app.package.toolchain = true;
            let pkg_id = app.package.package.clone();
            let req = CheckRequest::from_app(app, libraries, &store_path)?;
            if let Ok(product) = driver.check_for_library_docs(req) {
                let iface = unfiltered_interface(&product, pkg_id)?;
                let content = &archive.entries[&archive.head].content;
                let dependencies = content
                    .bindings
                    .values()
                    .map(|(id, _)| id.to_string())
                    .collect();
                let key = record_interface(
                    &product,
                    &iface,
                    content.version.to_string(),
                    dependencies,
                    facts,
                    &mut interfaces,
                )?;
                emit_interface(&iface, &key, index, &mut docs);
            }
        }
    }

    Ok((docs, interfaces))
}

fn record_interface(
    product: &CheckProduct,
    interface: &Interface<'_>,
    version: String,
    dependencies: Vec<String>,
    facts: &mut BTreeMap<String, PackageFacts>,
    interfaces: &mut BTreeMap<String, Value>,
) -> serde_json::Result<String> {
    let package = &interface.package;
    let key = format!("{}@{}", package.name, package.version);
    let card = product.authority_cards().get(package);
    facts.insert(
        key.clone(),
        PackageFacts::checked(version, card, dependencies),
    );
    interfaces.insert(key.clone(), serde_json::to_value(interface)?);
    Ok(key)
}

fn emit_interface(
    iface: &Interface<'_>,
    pkg_label: &str,
    index: &mut Vec<IndexRecord>,
    docs: &mut Vec<DocDocument>,
) {
    for module in &iface.modules {
        let mod_path = if module.path.is_empty() {
            iface.package.name.clone()
        } else {
            module.path.join("/")
        };
        let mod_id = format!("module/{pkg_label}/{mod_path}");
        let mod_dump = format!("symbols/{pkg_label}/{mod_path}.md");
        let mut mod_md = format!("# `{pkg_label}/{mod_path}`\n");
        if module.extends_core {
            mod_md.push_str("\n_Extends `core`._\n");
        }
        mod_md.push('\n');
        let module_doc = module.doc.as_deref();
        if let Some(doc) = module_doc {
            mod_md.push_str(doc);
            mod_md.push_str("\n\n");
        }

        for item in &module.items {
            let sym_id = format!("symbol/{}", item.definition);
            let sym_dump = format!("symbols/{}.md", item.definition);
            let mut sym_md = format!(
                "# `{}` ({})\n\n```hirsel\n{}\n```\n",
                item.definition, item.kind, item.signature
            );
            if let Some(doc) = &item.doc {
                sym_md.push_str("\n");
                sym_md.push_str(doc);
                sym_md.push('\n');
            }
            let summary = item.doc.as_deref().map_or_else(
                || truncate_chars(item.signature, 220),
                |doc| truncate_chars(doc.lines().next().unwrap_or(item.signature), 220),
            );
            let kw = extract_keywords(
                &[
                    item.definition.as_str(),
                    item.name.as_str(),
                    item.signature,
                    item.doc.as_deref().unwrap_or(""),
                ],
                24,
            );
            index.push(IndexRecord {
                id: sym_id.clone(),
                section: "symbols".into(),
                kind: DocKind::Symbol,
                title: item.definition.clone(),
                summary,
                source_path: pkg_label.to_owned(),
                dump_path: sym_dump.clone(),
                package: Some(pkg_label.to_owned()),
                signature: Some(item.signature.to_owned()),
                headings: Vec::new(),
                keywords: kw,
            });
            docs.push(DocDocument {
                id: sym_id,
                title: item.definition.clone(),
                kind: DocKind::Symbol,
                source_path: pkg_label.to_owned(),
                dump_path: sym_dump,
                text: sym_md,
                headings: Vec::new(),
            });

            mod_md.push_str(&format!(
                "## `{}` ({})\n\n```hirsel\n{}\n```\n",
                item.name, item.kind, item.signature
            ));
            if let Some(doc) = &item.doc {
                mod_md.push('\n');
                mod_md.push_str(doc);
                mod_md.push('\n');
            }
            mod_md.push('\n');
        }

        let headings = parse_headings(&mod_md);
        let member_names = module
            .items
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let summary = module_doc
            .and_then(|doc| doc.lines().find(|line| !line.trim().is_empty()))
            .map_or_else(
                || {
                    format!(
                        "{} public declaration(s) in {pkg_label}/{mod_path}",
                        module.items.len()
                    )
                },
                |line| truncate_chars(line, 220),
            );
        let kw = extract_keywords(
            &[
                pkg_label,
                &mod_path,
                &member_names,
                module_doc.unwrap_or(""),
            ],
            32,
        );
        index.push(IndexRecord {
            id: mod_id.clone(),
            section: "symbols".into(),
            kind: DocKind::Module,
            title: format!("{pkg_label}/{mod_path}"),
            summary,
            source_path: pkg_label.to_owned(),
            dump_path: mod_dump.clone(),
            package: Some(pkg_label.to_owned()),
            signature: None,
            headings: headings.clone(),
            keywords: kw,
        });
        docs.push(DocDocument {
            id: mod_id,
            title: format!("{pkg_label}/{mod_path}"),
            kind: DocKind::Module,
            source_path: pkg_label.to_owned(),
            dump_path: mod_dump,
            text: mod_md,
            headings,
        });
    }
}
