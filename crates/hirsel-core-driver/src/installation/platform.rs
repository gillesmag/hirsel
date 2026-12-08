//! Native code for a checked package closure. The installation selects the
//! signed index and key. Each read checks the bytes against that index.
use super::{Flavour, Installed, Meter};
use crate::native::{Link, NativeOptions};
use crate::{CheckProduct, CheckRequest, CorpusManifest, Driver, LibraryInput, Store};
use hirsel_code_admission_host::registration::PlatformSelection;
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_store::{hpack, kind};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub struct PlatformPack {
    pub(crate) root: ContentHash,
    file: Arc<hpack::SignedFile>,
    dev: ContentHash,
    release: ContentHash,
}

fn scope(
    compiler: CompilerIdentity,
    target: &str,
    image: ContentHash,
    engine: &[u8],
) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.fixed-library.v1",
        [&compiler.0.0[..], target.as_bytes(), &image.0, engine],
    )
}

impl PlatformPack {
    pub(crate) fn dev_store(&self, cache: Store) -> Store {
        cache.over_signed(self.file.clone(), self.dev)
    }

    pub(crate) fn release_store(&self) -> Store {
        Store::signed_package(self.file.clone(), self.release)
    }

    pub fn open(
        path: &Path,
        compiler: CompilerIdentity,
        target: &str,
        selection: &PlatformSelection,
    ) -> io::Result<Self> {
        let file = hpack::SignedFile::open(
            hpack::open(path)?,
            &[hpack::Verifier::Ed25519(&selection.public)],
            selection.index_bytes,
            &selection.root.0,
        )?;
        let dev = scope(compiler, target, selection.image, b"dev");
        let release = scope(compiler, target, selection.image, b"release");
        for key in [dev, release] {
            if file.get(kind::SELECTION, &key.0, &key.0)?.as_deref() != Some(&key.0[..]) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "platform pack target or compiler differs",
                ));
            }
        }
        Ok(Self {
            root: selection.root,
            file: Arc::new(file),
            dev,
            release,
        })
    }

    /// Build in private stores, then publish the complete container atomically.
    pub fn publish(
        directory: &Path,
        checked: &CheckProduct,
        options: &NativeOptions,
        signer: &Ed25519KeyPair,
    ) -> io::Result<PlatformSelection> {
        let public = signer
            .public_key()
            .as_ref()
            .try_into()
            .expect("Ed25519 public key");
        Self::produce(directory, checked, options, public, &|message| {
            Ok(signer.sign(message).as_ref().to_vec())
        })
    }

    fn produce(
        directory: &Path,
        checked: &CheckProduct,
        options: &NativeOptions,
        public: [u8; 32],
        sign: &dyn Fn(&[u8]) -> io::Result<Vec<u8>>,
    ) -> io::Result<PlatformSelection> {
        let image = checked
            .image
            .as_ref()
            .ok_or_else(|| io::Error::other("platform pack requires a checked image"))?;
        std::fs::create_dir_all(directory)?;
        let scratch = tempfile::tempdir_in(directory)?;
        let dev = Store::cas_artifact(&scratch.path().join("dev"))?;
        let release = Store::cas_artifact(&scratch.path().join("release"))?;
        let roots = checked
            .fixed_library_roots(|id| {
                id.version == "1"
                    && matches!(
                        id.name.as_str(),
                        "core" | "std" | "store" | "runner" | "platform" | "hirsel.ai/auth"
                    )
            })
            .map_err(io::Error::other)?;
        checked
            .prebuilt_std_into(&options.target, release.clone(), roots.clone())
            .and_then(|side| side.lower(None))
            .map_err(io::Error::other)?;
        let mut instances = 0;
        // Development objects are individually keyed. Release decoded IR and
        // source maps between batches even for large platform modules.
        for batch in roots.chunks(64) {
            let product = checked.prebuild_batch(image);
            let (built, _) = product
                .prepare_fixed_library(image, options, &dev, batch.to_vec())
                .map_err(io::Error::other)?;
            instances += built.instances;
            dev.commit()?;
        }
        if instances == 0 {
            return Err(io::Error::other(
                "platform pack has no fixed library functions",
            ));
        }
        let image = image.content()?;
        let mut entries = Vec::new();
        for (engine, store) in [(b"dev".as_slice(), dev), (b"release".as_slice(), release)] {
            let origin = scope(options.compiler, &options.target, image, engine).0;
            entries.push(hpack::Put {
                kind: kind::SELECTION,
                name: origin,
                origin,
                revision: None,
                bytes: hirsel_store::Entry::Pending(origin.as_slice().into()),
            });
            store.commit()?;
            for kind in [kind::RECORD, kind::BLOB] {
                for key in store.keys(kind)? {
                    let bytes = store
                        .entry(kind, key)?
                        .ok_or_else(|| io::Error::other("missing compiled package entry"))?;
                    entries.push(hpack::Put {
                        kind,
                        name: key.0,
                        origin,
                        revision: None,
                        bytes,
                    });
                }
            }
        }
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        let detached = OnceCell::new();
        let signature = |message: &[u8]| {
            let bytes = sign(message)?;
            ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public)
                .verify(message, &bytes)
                .map_err(|_| {
                    io::Error::other("platform signature does not verify the rebuilt index")
                })?;
            detached
                .set(bytes.clone())
                .map_err(|_| io::Error::other("duplicate platform signature"))?;
            Ok(bytes)
        };
        let cosign = hpack::Cosign {
            key: hpack::Verifier::Ed25519(&public),
            sign: &signature,
        };
        hpack::write_sealed(
            staged.as_file_mut(),
            hpack::Seal::Signed(&[cosign]),
            entries,
        )?;
        let (index_bytes, root) = hpack::SignedFile::selection(staged.as_file())?;
        let root = ContentHash(root);
        let selection = PlatformSelection {
            image,
            public,
            root,
            index_bytes,
            signature: detached.into_inner().expect("writer sealed the pack"),
        };
        hirsel_durable_publish::durable_publish(staged.path(), &Self::path(directory, &selection))?;
        Ok(selection)
    }
    pub fn path(directory: &Path, selection: &PlatformSelection) -> PathBuf {
        directory.join(format!(
            "{}-{}.hpack",
            ContentHash(selection.public),
            selection.root
        ))
    }
}

impl Installed {
    pub fn platform_pack(
        &self,
        compiler: CompilerIdentity,
        target: &str,
    ) -> io::Result<Option<PlatformPack>> {
        self.registration
            .platform
            .get(target)
            .map(|selection| {
                PlatformPack::open(
                    &PlatformPack::path(&self.cache().join("platform"), selection),
                    compiler,
                    target,
                    selection,
                )
            })
            .transpose()
    }

    pub fn publish_platform(
        compiler: CompilerIdentity,
        root: &Path,
        inputs: &Path,
        signer: &Ed25519KeyPair,
    ) -> io::Result<()> {
        Self::produce_platform(compiler, root, inputs, |dir, checked, options| {
            PlatformPack::publish(dir, checked, options, signer)
        })
    }

    pub fn reproduce_platform(
        compiler: CompilerIdentity,
        root: &Path,
        inputs: &Path,
        seals: &Path,
    ) -> io::Result<()> {
        let selections: BTreeMap<String, PlatformSelection> =
            serde_json::from_slice(&std::fs::read(seals)?).map_err(io::Error::other)?;
        Self::produce_platform(compiler, root, inputs, |dir, checked, options| {
            let published = selections.get(&options.target).ok_or_else(|| {
                io::Error::other("missing published platform signature for target")
            })?;
            PlatformPack::produce(dir, checked, options, published.public, &|_| {
                Ok(published.signature.clone())
            })
        })
    }

    fn produce_platform(
        compiler: CompilerIdentity,
        root: &Path,
        inputs: &Path,
        publish: impl Fn(&Path, &CheckProduct, &NativeOptions) -> io::Result<PlatformSelection>,
    ) -> io::Result<()> {
        let _lock = super::profiles::lock(root)?;
        let mut installed = Self::at(root)?
            .ok_or_else(|| io::Error::other("platform pack requires an installed toolchain"))?;
        let scratch = tempfile::tempdir()?;
        let cache = installed.cache();
        use hirsel_pkg::{package_lock::Mode, package_workspace::Workspace};
        use hirsel_pkg_registry::{
            package_lock::Lock, package_resolve::Resolution, package_sources::PackageSources,
        };
        let workspace = Workspace::discover(inputs)
            .map_err(|error| io::Error::other(error.to_string()))?
            .ok_or_else(|| io::Error::other("missing platform pack dependency manifest"))?;
        let member = workspace
            .member
            .clone()
            .ok_or_else(|| io::Error::other("platform pack inputs must select a package"))?;
        let store =
            PackageSources::with_transport(Some(inputs.join("vendor")), Mode::FROZEN.transport())
                .map_err(io::Error::other)?
                .with_temporary_cache(scratch.path().join("packages"));
        let resolved = Resolution::resolve(workspace, store, true)
            .map_err(|error| io::Error::other(error.to_string()))?;
        Lock::compare(&resolved, Mode::FROZEN).map_err(io::Error::other)?;
        let app = resolved.package_dir(&member, false, || {
            Ok(Some(hirsel_pkg::installed::InstalledPackages(
                cache.clone(),
            )))
        })?;
        let mut meter = Meter::new(false);
        let image =
            installed.package_image(compiler, scratch.path(), app.dependencies, &mut meter)?;
        let request = CheckRequest {
            manifest: None,
            inputs: CorpusManifest {
                core: image.directory()?.inputs.core.clone(),
                packages: Vec::new(),
            },
            store: scratch.path().join("request"),
            library: LibraryInput::Image(image),
            entry: None,
        };
        let product = Driver::new(compiler).check(request, &mut meter)?;
        if !product.accepted() {
            return Err(io::Error::other(format!(
                "platform library check refused: {:?} {:?}",
                product.diagnostics, product.incomplete
            )));
        }
        let targets = installed
            .runtimes()
            .filter(|(flavour, _, _)| *flavour == Flavour::PLAIN)
            .map(|(_, target, _)| target.to_owned())
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return Err(io::Error::other(
                "platform pack requires an installed executable runtime",
            ));
        }
        for target in targets {
            let options = NativeOptions::development(
                compiler,
                target.clone(),
                installed.runtime(&target, Flavour::PLAIN).unwrap(),
                Link::Installed(
                    installed
                        .link(&target)
                        .ok_or_else(|| io::Error::other("missing platform link recipe"))?,
                ),
                scratch.path().join("program"),
                crate::store::collect::user()?,
            );
            let selection = publish(&cache.join("platform"), &product, &options)?;
            installed.registration.platform.insert(target, selection);
        }
        installed.registration.write(root)
    }
}
