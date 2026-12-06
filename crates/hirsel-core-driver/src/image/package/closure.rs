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
/// Mark the image at `path` used now: `gc` evicts the least recently used
/// images first (`store::collect`). An image the user cannot touch is still
/// read, and only ages.
fn used(path: &Path) {
    let _ = std::fs::File::open(path)
        .and_then(|directory| directory.set_modified(std::time::SystemTime::now()));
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

/// The images of a request's imaged packages, each opened by its key or
/// produced on a miss, children first.
struct Images<'a> {
    compiler: hirsel_core_ids::CompilerIdentity,
    request: &'a CheckRequest,
    toolchain: &'a Arc<CoreImage>,
    stores: &'a ImageStores<'a>,
    /// The build or test request's remote, the only way to a received image.
    remote: Option<&'a crate::store::remote::Remote>,
    /// The source files checked to produce the images that missed.
    files: usize,
    /// Each imaged package's key, image and the packages below it in
    /// composition order, itself last; `None` for one without an image.
    done: BTreeMap<PackageId, Option<(ContentHash, Arc<PackageImage>, Vec<PackageId>)>>,
}
impl Images<'_> {
    fn imaged(&self, package: &PackageId) -> Option<&PackageManifest> {
        self.request
            .inputs
            .packages
            .iter()
            .find(|p| &p.package == package && has_image(p))
    }
    fn image(&mut self, package: &PackageId, meter: &mut Meter) -> io::Result<bool> {
        if let Some(done) = self.done.get(package) {
            return Ok(done.is_some());
        }
        let manifest = self.imaged(package).expect("an imaged package").clone();
        // A cycle of imaged packages has no image: the request refuses it.
        self.done.insert(package.clone(), None);
        let mut children = vec![];
        let mut below: Vec<PackageId> = vec![];
        let mut rests = BTreeSet::new();
        for (alias, child) in &bindings(&manifest) {
            if self.imaged(child).is_none() {
                if !self.toolchain.directory()?.stamps.contains_key(child) {
                    return Ok(false);
                }
                continue;
            }
            if !self.image(child, meter)? {
                return Ok(false);
            }
            let (key, image, closure) = self.done[child].as_ref().unwrap();
            rests.extend(image.builders.iter().copied());
            children.push((alias.clone(), *key));
            for package in closure {
                if !below.contains(package) {
                    below.push(package.clone());
                }
            }
        }
        let mut input = self.request.clone();
        input.inputs.packages = vec![manifest];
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
        let children: Vec<_> = children.iter().map(|(alias, key)| (alias, *key)).collect();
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
            if image.is_some() {
                used(&path);
            }
        }
        if image.is_none() {
            image = self.received(key)?;
        }
        if image.is_none() {
            let base = CoreImage::compose(self.toolchain, &self.images(&below))?;
            input.store = path.clone();
            self.files += input.inputs.packages[0].sources.len();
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
        let Some(image) = image else {
            return Ok(false);
        };
        below.push(package.clone());
        self.done.insert(package.clone(), Some((key, image, below)));
        Ok(true)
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
        if image.is_some() {
            used(&path);
        } else if remote.receive_image(&store, &offer, &path)? {
            image = open()?;
        }
        Ok(image.filter(|image| image.identity == offer.root))
    }
    fn images(&self, packages: &[PackageId]) -> Vec<Arc<PackageImage>> {
        packages
            .iter()
            .map(|package| Arc::clone(&self.done[package].as_ref().unwrap().1))
            .collect()
    }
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
    remote: Option<&crate::store::remote::Remote>,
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
    let mut images = Images {
        compiler,
        request,
        toolchain: &toolchain,
        stores,
        remote,
        files: 0,
        done: BTreeMap::new(),
    };
    let mut order: Vec<PackageId> = vec![];
    for package in &imaged {
        if !images.image(package, meter)? {
            return Ok(None);
        }
        for below in &images.done[package].as_ref().unwrap().2 {
            if !order.contains(below) {
                order.push(below.clone());
            }
        }
    }
    let files = images.files;
    let composed_images = images.images(&order);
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
