//! Opening or producing the package images of a request's closure, each by
//! its key, and composing them over the toolchain image (PKG §10).
use super::*;

/// A package's image key: its stamp, the toolchain's content identity and, in alias
/// order, each binding's alias with the key of the package it selects.
fn image_key(
    compiler: hirsel_core_ids::CompilerIdentity,
    stamp: ContentHash,
    toolchain: ContentHash,
    children: &[(&String, ContentHash)],
) -> io::Result<ContentHash> {
    Ok(ContentHash::of_parts(
        "hirsel.package-image-key.v1",
        [
            &compiler.checker().0.0[..],
            &FORMAT.to_le_bytes(),
            &stamp.0,
            &toolchain.0,
            &encode(&children)?,
        ],
    ))
}
/// The aliases a package's source names its dependencies by: those its
/// manifest gives, and the last name component of each dependency without one.
fn bindings(package: &PackageManifest) -> BTreeMap<String, PackageId> {
    let mut aliases = package
        .namespace
        .as_ref()
        .map(|namespace| namespace.aliases.clone())
        .unwrap_or_default();
    for dependency in &package.dependencies {
        if !aliases.values().any(|named| named == dependency) {
            let short = dependency
                .name
                .rsplit('/')
                .next()
                .unwrap_or(&dependency.name);
            aliases
                .entry(short.to_owned())
                .or_insert_with(|| dependency.clone());
        }
    }
    aliases
}

/// The directory, below the user's images, of the images that rest on
/// `builders`' received images.
fn resting(images: &Path, builders: &[ContentHash]) -> PathBuf {
    let id = ContentHash::of_parts(
        "hirsel.image-builders.v1",
        builders.iter().map(|builder| &builder.0[..]),
    );
    images.join(RECEIVED).join(id.to_string())
}
/// Where received images, their records and their pages are kept, apart
/// from the images this host checked.
const RECEIVED: &str = "received";

/// Whether `package` has an image (PKG §10): a published package, or a
/// toolchain library other than `core` and `std` read from its installed
/// archive.
pub fn has_image(package: &PackageManifest) -> bool {
    let Some(namespace) = &package.namespace else {
        return false;
    };
    namespace.root.is_some()
        || (package.toolchain
            && !["core", "std"].contains(&package.package.name.as_str())
            && !package.sources.is_empty()
            && package
                .sources
                .iter()
                .all(|source| source.captured.as_ref().is_some_and(|c| !c.on_disk)))
}

/// Where a request's package images are kept, one store per image key.
pub struct ImageStores<'a> {
    /// Directories of images this host checked or its toolchain shipped,
    /// opened in order and never written.
    pub checked: &'a [PathBuf],
    /// The directory a missing image is produced in, opened last.
    pub produced: &'a Path,
}

enum Dependency {
    Toolchain(PackageId),
    Image(usize),
    Cycle,
}

struct Job<'a> {
    manifest: &'a PackageManifest,
    children: Vec<(String, Dependency)>,
    depth: usize,
}

struct Plan<'a> {
    manifests: BTreeMap<&'a PackageId, &'a PackageManifest>,
    visiting: BTreeMap<PackageId, Option<usize>>,
    jobs: Vec<Job<'a>>,
}

impl<'a> Plan<'a> {
    fn new(request: &'a CheckRequest) -> Self {
        let mut manifests = BTreeMap::new();
        for manifest in request
            .inputs
            .packages
            .iter()
            .filter(|manifest| has_image(manifest))
        {
            manifests.entry(&manifest.package).or_insert(manifest);
        }
        Self {
            manifests,
            visiting: BTreeMap::new(),
            jobs: Vec::new(),
        }
    }

    fn visit(&mut self, package: PackageId) -> Dependency {
        let Some(&manifest) = self.manifests.get(&package) else {
            return Dependency::Toolchain(package);
        };
        if let Some(visited) = self.visiting.get(&package) {
            return visited.map_or(Dependency::Cycle, Dependency::Image);
        }
        self.visiting.insert(package.clone(), None);
        let children: Vec<_> = bindings(manifest)
            .into_iter()
            .map(|(alias, child)| (alias, self.visit(child)))
            .collect();
        let depth = children
            .iter()
            .filter_map(|(_, child)| match child {
                Dependency::Image(index) => Some(self.jobs[*index].depth + 1),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let index = self.jobs.len();
        self.jobs.push(Job {
            manifest,
            children,
            depth,
        });
        self.visiting.insert(package, Some(index));
        Dependency::Image(index)
    }
}

struct Built {
    key: ContentHash,
    image: Arc<PackageImage>,
    // Packages in composition order, with this job last.
    closure: Vec<usize>,
    files: usize,
}

type Outcome = Result<Option<Built>, Arc<io::Error>>;

/// The images of a request's imaged packages, each opened by its key or
/// produced on a miss, children first.
struct Images<'a> {
    compiler: hirsel_core_ids::CompilerIdentity,
    request: &'a CheckRequest,
    toolchain: &'a Arc<CoreImage>,
    stores: &'a ImageStores<'a>,
    /// The build or test request's remote, the only way to a received image.
    remote: Option<&'a crate::remote::Remote>,
}
impl Images<'_> {
    fn image(
        &self,
        index: usize,
        job: &Job<'_>,
        done: &[Option<Outcome>],
        meter: &mut Meter,
    ) -> Outcome {
        let mut children = vec![];
        let mut below = vec![];
        let mut rests = BTreeSet::new();
        for (alias, child) in &job.children {
            let built = match child {
                Dependency::Toolchain(package) => {
                    if !self.toolchain.directory()?.stamps.contains_key(package) {
                        return Ok(None);
                    }
                    continue;
                }
                Dependency::Cycle => return Ok(None),
                Dependency::Image(child) => match finished(done, *child) {
                    Ok(Some(built)) => built,
                    Ok(None) => return Ok(None),
                    Err(error) => return Err(Arc::clone(error)),
                },
            };
            rests.extend(built.image.builders.iter().copied());
            children.push((alias, built.key));
            for package in &built.closure {
                if !below.contains(package) {
                    below.push(*package);
                }
            }
        }
        let mut input = self.request.clone();
        input.inputs.packages = vec![job.manifest.clone()];
        // An image records no ceiling: each request applies its own (§11).
        if let Some(namespace) = &mut input.inputs.packages[0].namespace {
            namespace.authority.clear();
        }
        input.entry = None;
        input.capture_sources()?;
        input.inputs.normalise(input.manifest.as_deref());
        let stamp = stamp(
            &input.inputs.packages[0],
            input.manifest.as_deref(),
            None,
            false,
        )?;
        let key = image_key(
            self.compiler,
            stamp.hash,
            self.toolchain.content()?,
            &children,
        )?;
        // An image checked over received images is kept with them, under
        // their builders, and is one of theirs for every later use.
        let rests: Vec<ContentHash> = rests.into_iter().collect();
        let name = key.to_string();
        let path = match rests.is_empty() {
            true => self.stores.produced.join(&name),
            false => resting(self.stores.produced, &rests).join(&name),
        };
        // A damaged image is a miss, like an absent one.
        let mut image = None;
        if rests.is_empty() {
            for store in self.stores.checked {
                image = PackageImage::open(self.compiler, &store.join(&name), key, vec![])
                    .unwrap_or(None);
                if image.is_some() {
                    break;
                }
            }
        }
        if image.is_none() {
            image = PackageImage::open(self.compiler, &path, key, rests.clone()).unwrap_or(None);
        }
        if image.is_none() {
            image = self.received(key)?;
        }
        let mut files = 0;
        if image.is_none() {
            let base = CoreImage::compose(self.toolchain, &images(done, &below))?;
            input.store = path.clone();
            files = input.inputs.packages[0].sources.len();
            // Checked as the checker: no record names a host's code generator.
            image = Driver::new(self.compiler.checker())
                .produce_package_image(input, &base, key, meter)?
                .map(|image| {
                    // A builder signs only images its own checker produced.
                    if let Some(remote) = self.remote {
                        remote.offer_image(&path, key, rests.clone());
                    }
                    PackageImage::open(self.compiler, &path, key, rests)
                })
                .transpose()?
                .flatten();
        }
        below.push(index);
        Ok(image.map(|image| Built {
            key,
            image,
            closure: below,
            files,
        }))
    }
    /// The image under `key` that a trusted checker signed, received or kept
    /// from an earlier request, with each page checked against its digest and
    /// its root against the format before it opens.
    fn received(&self, key: ContentHash) -> io::Result<Option<Arc<PackageImage>>> {
        let Some(remote) = self.remote else {
            return Ok(None);
        };
        let store = remote.image_store()?;
        let Some(offer) = remote.package_image(&store, key)? else {
            return Ok(None);
        };
        let path = resting(self.stores.produced, &offer.builders).join(key.to_string());
        let open = || PackageImage::open(self.compiler, &path, key, offer.builders.clone());
        let mut image = open()?;
        if image.is_none() {
            remote.receive_image(&store, &offer, &path)?;
            image = open()?;
        }
        Ok(image.filter(|image| image.identity == offer.root))
    }
    fn build(&self, jobs: &[Job<'_>], meter: &mut Meter) -> io::Result<Vec<Option<Outcome>>> {
        let run = |index: usize, done: &[Option<Outcome>], meter: &mut Meter| {
            // A lazy image page can report an IO error through unwinding.
            // Keep it in the job's outcome so root and alias order still win.
            hirsel_core_ids::published::catch_io(|| {
                Ok(self.image(index, &jobs[index], done, meter))
            })
            .unwrap_or_else(|error| Err(Arc::new(error)))
        };
        let mut done: Vec<_> = (0..jobs.len()).map(|_| None).collect();
        if hirsel_guard::jobs() == 1 || meter.enabled() {
            for index in 0..jobs.len() {
                done[index] = Some(run(index, &done, meter));
            }
            return Ok(done);
        }
        let mut levels = Vec::<Vec<usize>>::new();
        for (index, job) in jobs.iter().enumerate() {
            if levels.len() <= job.depth {
                levels.resize_with(job.depth + 1, Vec::new);
            }
            levels[job.depth].push(index);
        }
        for level in levels {
            if let [index] = level.as_slice() {
                done[*index] = Some(run(*index, &done, meter));
                continue;
            }
            // The allocator's process limit covers every worker. Guard workers
            // also share this job budget with pools nested inside each image.
            let built = hirsel_guard::in_order(level, |index| {
                let result = run(index, &done, &mut Meter::new(false));
                Ok::<_, io::Error>((index, result))
            })?;
            for (index, result) in built {
                done[index] = Some(result);
            }
        }
        Ok(done)
    }
}

fn finished(done: &[Option<Outcome>], index: usize) -> &Outcome {
    done[index].as_ref().expect("dependencies finish first")
}

fn images(done: &[Option<Outcome>], packages: &[usize]) -> Vec<Arc<PackageImage>> {
    packages
        .iter()
        .map(|&index| {
            Arc::clone(
                &finished(done, index)
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .image,
            )
        })
        .collect()
}

/// Give `request` the checked images of its imaged packages other than
/// `member` (when named), composed over its toolchain image (PKG §10). Each is
/// opened by key from `stores`; a miss is produced there, children first. Only
/// with `remote`, a build or test request's, does it read or produce an image
/// resting on a received one: every other caller uses only images this host
/// checked or its toolchain shipped. The reply is the number of source files
/// checked to produce the images that missed. A refused package or a package
/// with a source dependency outside the toolchain image leaves the request
/// to be checked from source.
pub fn use_package_images(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: &mut CheckRequest,
    member: Option<&PackageId>,
    stores: &ImageStores<'_>,
    remote: Option<&crate::remote::Remote>,
    meter: &mut Meter,
) -> io::Result<Option<usize>> {
    let (toolchain, reachable) = match &request.library {
        LibraryInput::Image(image) => (Arc::clone(image), false),
        LibraryInput::ReachableImage(image) => (Arc::clone(image), true),
        _ => return Ok(None),
    };
    let imaged: Vec<PackageId> = request
        .inputs
        .packages
        .iter()
        .filter(|p| member != Some(&p.package) && has_image(p))
        .map(|p| p.package.clone())
        .collect();
    if imaged.is_empty() || toolchain.composition.is_some() {
        return Ok(None);
    }
    let images_builder = Images {
        compiler,
        request,
        toolchain: &toolchain,
        stores,
        remote,
    };
    let _phase = hirsel_meter::trace::span("package images");
    let mut plan = Plan::new(request);
    let roots: Vec<_> = imaged
        .into_iter()
        .map(|package| {
            let Dependency::Image(root) = plan.visit(package) else {
                unreachable!("an imaged root has a job");
            };
            root
        })
        .collect();
    let done = images_builder.build(&plan.jobs, meter)?;
    let mut order: Vec<PackageId> = vec![];
    let mut indices = vec![];
    let mut files = 0;
    // Read each root and the alias-ordered result it inherited, regardless of
    // which image resolved first.
    for root in roots {
        let built = match finished(&done, root) {
            Ok(Some(built)) => built,
            Ok(None) => return Ok(None),
            Err(error) => {
                let error = Arc::clone(error);
                drop(done);
                return Err(Arc::try_unwrap(error).expect("only this report owns the error"));
            }
        };
        for &below in &built.closure {
            if !indices.contains(&below) {
                indices.push(below);
                order.push(plan.jobs[below].manifest.package.clone());
                files += finished(&done, below)
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .files;
            }
        }
    }
    let composed_images = images(&done, &indices);
    if let Some(remote) = remote {
        let builders: Vec<ContentHash> = composed_images
            .iter()
            .flat_map(|image| image.builders.iter().copied())
            .collect();
        remote.rests_on(&builders);
    }
    let composed = CoreImage::compose(&toolchain, &composed_images)?;
    for package in &mut request.inputs.packages {
        if order.contains(&package.package) {
            package.sources.clear();
        }
    }
    request.library = if reachable {
        LibraryInput::ReachableImage(composed)
    } else {
        LibraryInput::Image(composed)
    };
    Ok(Some(files))
}
