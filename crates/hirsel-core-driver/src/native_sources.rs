//! Native sites bind stable item identities to this request's source snapshot.
use super::*;
use hirsel_core_ir::source::{ItemSource, SourceFile, SourceMap};

impl CheckProduct {
    /// Link the development objects, rebuilding any whose stored bytes fail
    /// verification. Each pass verifies its inputs and contributes to the work counters.
    pub fn build_objects(
        &self,
        entry: &DefPath,
        reached: &mut crate::Reachable<'_>,
        options: &NativeOptions,
    ) -> Result<BuildProduct, NativeStop> {
        self.build_objects_inner(entry, reached, options, None)
    }

    pub(crate) fn build_with_sources(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<(BuildProduct, SourceMap), NativeStop> {
        let mut reached = self.reachable_objects(entry, options)?;
        let mut sources = None;
        let product = self.build_objects_inner(entry, &mut reached, options, Some(&mut sources))?;
        Ok((product, sources.unwrap_or_default()))
    }

    fn build_objects_inner(
        &self,
        entry: &DefPath,
        reached: &mut crate::Reachable<'_>,
        options: &NativeOptions,
        mut out_sources: Option<&mut Option<SourceMap>>,
    ) -> Result<BuildProduct, NativeStop> {
        self.walk_program_exports(entry, reached, options, |_, _, _| Ok(()))?;
        let options = &options.with_bound_exec()?;
        let mut refused = BTreeSet::new();
        let mut rebuild = BTreeSet::new();
        let mut compiled = 0;
        let mut work = crate::reach::ReachCounters::default();
        let mut linked = self.build_once(
            entry,
            reached,
            options,
            &rebuild,
            out_sources.as_deref_mut(),
        )?;
        loop {
            match linked {
                crate::native::Linked::Built(mut product) => {
                    product.compiled += compiled;
                    let reach = &mut product.reach;
                    reach.expanded += work.expanded;
                    reach.instance_path += work.instance_path;
                    reach.objects_verified += work.objects_verified;
                    reach.objects_refused = refused.len() as u64;
                    return Ok(product);
                }
                crate::native::Linked::Damaged(instances, before, counters) => {
                    compiled += before;
                    work.expanded += counters.expanded;
                    work.instance_path += counters.instance_path;
                    work.objects_verified += counters.objects_verified;
                    let instances: BTreeSet<_> = instances.into_iter().collect();
                    for instance in &instances {
                        if !refused.insert(instance.clone()) {
                            return Err(NativeStop::Link(format!(
                                "rebuilt object of {} failed its check",
                                instance.definition
                            )));
                        }
                    }
                    rebuild = instances;
                    let mut again = self.reachable_rebuilding(entry, options, &rebuild, false)?;
                    linked = self.build_once(
                        entry,
                        &mut again,
                        options,
                        &rebuild,
                        out_sources.as_deref_mut(),
                    )?;
                }
            }
        }
    }

    /// A law build reads checked decision arms even for functions it never
    /// emits. Ordinary builds need only the source positions.
    pub(crate) fn tripwires(&self) -> io::Result<&std::sync::Arc<hirsel_core_ir::law::Tripwires>> {
        self.tripwires
            .get_or_init(|| {
                let mut inventory = (*self.tripwire_inventory).clone();
                for (path, calls) in &*self.fail_calls {
                    if let Some(product) = self.definitions.get(path)
                        && product.check.function.is_some()
                    {
                        let module = product.transient_ir().map_err(|error| error.to_string())?;
                        inventory.define_fails(path.clone(), &module, calls.clone());
                    }
                }
                Ok(std::sync::Arc::new(inventory))
            })
            .as_ref()
            .map_err(|error| io::Error::other(error.as_str()))
    }

    /// Demand only the source files named by native units. The published image
    /// has compact source rows, so this never loads a library file's syntax tree.
    pub fn native_sources(&self, items: &[DefPath]) -> io::Result<SourceMap> {
        let items: Vec<&DefPath> = items.iter().collect();
        self.source_map(&self.source_rows(&items)?)
    }

    /// The rows of a link's items: those of `prior`'s items at `recorded`
    /// (path indices) borrowed from the record where the record's place still
    /// holds, the rest and `items` found. A recorded place holds when its file
    /// is the image's, which the record's key names, or when the request's
    /// files are the record's (`same_files`), which fixes every file and
    /// offset. Each distinct item, in path order.
    pub(crate) fn link_rows<'p>(
        &self,
        prior: Option<&'p crate::reach::Reach>,
        recorded: &[u32],
        items: &[&'p DefPath],
        same_files: bool,
    ) -> io::Result<Vec<SourceRow<'p>>> {
        let mut rest = items.to_vec();
        let mut rows = Vec::with_capacity(recorded.len());
        if let Some(prior) = prior {
            let request: BTreeSet<SourceId> = self.files.iter().map(|f| f.file).collect();
            for &i in recorded {
                let path = prior.path(i as usize);
                match prior.place(i as usize) {
                    Some((module, source, file_offset))
                        if same_files || !request.contains(&source) =>
                    {
                        rows.push(SourceRow {
                            path,
                            module,
                            source,
                            file_offset,
                        })
                    }
                    _ => rest.push(path),
                }
            }
        }
        rows.extend(self.source_rows(&rest)?);
        rows.sort_unstable_by(|a, b| a.path.cmp(b.path));
        rows.dedup_by(|a, b| a.path == b.path);
        Ok(rows)
    }

    /// Each distinct item, in path order, with its module and file offset.
    pub(crate) fn source_rows<'p>(&self, items: &[&'p DefPath]) -> io::Result<Vec<SourceRow<'p>>> {
        hirsel_core_ids::published::catch_io(|| {
            let mut items = items.to_vec();
            items.sort_unstable();
            items.dedup();
            items
                .into_iter()
                .map(|path| {
                    let header = self.headers.get(path).ok_or_else(|| {
                        io::Error::other(format!("native source item is not indexed: {path}"))
                    })?;
                    let (module, source, item) = header.anchor;
                    let file_offset = match self.files.iter().find(|file| file.file == source) {
                        Some(file) => file.syntax.items[item as usize].file_offset,
                        None => self
                            .image
                            .as_ref()
                            .ok_or_else(|| io::Error::other("native source has no package image"))?
                            .file_offset((source, item))?,
                    };
                    Ok(SourceRow {
                        path,
                        module,
                        source,
                        file_offset,
                    })
                })
                .collect()
        })
    }

    /// The source map of `rows`, files numbered by first use.
    pub(crate) fn source_map(&self, rows: &[SourceRow<'_>]) -> io::Result<SourceMap> {
        hirsel_core_ids::published::catch_io(|| {
            let mut result = SourceMap {
                points: Default::default(),
                files: vec![],
                items: BTreeMap::new(),
            };
            let mut files = BTreeMap::new();
            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                let file = if let Some(&file) = files.get(&row.source) {
                    file
                } else {
                    let source = match self.files.iter().find(|file| file.file == row.source) {
                        Some(file) => SourceFile {
                            path: file.logical.clone(),
                            digest: file.source,
                            text: file.syntax.source.clone(),
                        },
                        None => self
                            .image
                            .as_ref()
                            .unwrap()
                            .native_source_file(row.source)?,
                    };
                    let file = u32::try_from(result.files.len())
                        .map_err(|_| io::Error::other("native source file table exceeds u32"))?;
                    result.files.push(source);
                    files.insert(row.source, file);
                    file
                };
                items.push((
                    row.path.clone(),
                    ItemSource {
                        file,
                        file_offset: row.file_offset,
                    },
                ));
            }
            // Rows are in path order and distinct: the map is built in bulk.
            result.items = items.into_iter().collect();
            Ok(result)
        })
    }
}

/// One tripwire of a checked request, placed in its source (`docs/laws.md`,
/// "Tripwire reach"). `test_source` marks a site in a test source file: the
/// law's own check, which no package's reach counts.
#[derive(Clone, Debug)]
pub struct TripwireRow {
    pub key: String,
    pub kind: &'static str,
    pub definition: DefPath,
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub test_source: bool,
}

impl CheckProduct {
    /// Every tripwire of the request in dense index order, so a row's index is
    /// the site's index in an observed run's reach table.
    pub fn tripwire_rows(&self) -> io::Result<Vec<TripwireRow>> {
        let inventory = self.tripwires()?;
        let definitions: Vec<&DefPath> = inventory.sites().map(|(path, _)| path).collect();
        let rows = self.source_rows(&definitions)?;
        let mut tests: BTreeSet<SourceId> = self
            .files
            .iter()
            .filter(|file| file.test_source)
            .map(|file| file.file)
            .collect();
        if let Some(image) = &self.image {
            tests.extend(image.directory()?.test_sources.iter().copied());
        }
        let test_source: BTreeMap<&DefPath, bool> = rows
            .iter()
            .map(|row| (row.path, tests.contains(&row.source)))
            .collect();
        let map = self.source_map(&rows)?;
        let positions = map.positions();
        inventory
            .sites()
            .zip(inventory.keys())
            .map(|((definition, site), key)| {
                let (file, line, col) = positions
                    .position(definition, site.start)
                    .ok_or_else(|| io::Error::other(format!("tripwire {key} has no source")))?;
                Ok(TripwireRow {
                    kind: site.kind.word(),
                    definition: definition.clone(),
                    file: file.path.clone(),
                    line,
                    col,
                    test_source: test_source[definition],
                    key,
                })
            })
            .collect()
    }
}

/// One native item's place in the source snapshot.
pub(crate) struct SourceRow<'p> {
    pub(crate) path: &'p DefPath,
    pub(crate) module: ModuleId,
    pub(crate) source: SourceId,
    pub(crate) file_offset: u32,
}

/// What a source map rests on besides the image (which the record's key
/// names) and its items: each request file's occurrence, module, name and
/// text. Equal files give each item the same file and offset.
pub(crate) fn files_digest(product: &CheckProduct) -> io::Result<ContentHash> {
    let files: Vec<_> = product
        .files
        .iter()
        .map(|f| (f.file, f.module, &f.logical, f.source))
        .collect();
    crate::native::key("hirsel.core-reach-files.v2", &files)
}

/// The digest of the source map `source_map(rows)` builds: each item's path,
/// file and offset, and each file's name and text. A request file's text is
/// its bytes' hash; an image file's is the image's.
pub(crate) fn sources_digest(
    product: &CheckProduct,
    rows: &[SourceRow<'_>],
) -> io::Result<ContentHash> {
    let mut files = BTreeMap::new();
    for row in rows {
        if files.contains_key(&row.source) {
            continue;
        }
        let file = match product.files.iter().find(|file| file.file == row.source) {
            Some(file) => (file.logical.clone(), file.source),
            None => {
                let file = product.image.as_ref().unwrap().native_source(row.source)?;
                (file.logical, file.digest)
            }
        };
        files.insert(row.source, file);
    }
    let rows: Vec<_> = rows
        .iter()
        .map(|r| (r.path, r.source, r.file_offset))
        .collect();
    crate::native::key(
        "hirsel.core-source-map.v3",
        &(rows, files.into_iter().collect::<Vec<_>>()),
    )
}
