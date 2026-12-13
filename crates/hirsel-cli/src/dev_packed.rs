//! Serving a dev Place from dev's own pack host: its module, its open and its
//! staged edits.
use super::*;
use crate::launcher::pack_host::{DevAdmission, DevModule};

pub(super) type Admission = Result<Box<DevAdmission>, String>;

/// A packed Place's module, and what a Stage of it names.
pub(super) struct Stageable {
    pub(super) digest: [u8; 32],
    pub(super) revision: Vec<u8>,
    pub(super) target: String,
    pub(super) schema: ContentHash,
    /// The admitted image, until dev's launcher holds it.
    pub(super) host: Option<crate::launcher::Image>,
}

/// A packed image's release identity before its Place reported its Describe.
pub(super) const UNREPORTED: [u8; 32] = [0; 32];

impl Image {
    pub(super) fn read(
        path: &Path,
        options: &Options,
        number: u64,
        root_limit: u64,
        exec: Vec<String>,
    ) -> Result<Self, Error> {
        let mut file = fs::File::open(path)?;
        let exec = if hirsel_launch::read_services(&file).is_ok_and(|services| services.exec) {
            exec
        } else {
            Vec::new()
        };
        let (describe, identity) = if hirsel_launch::is_place(&file) {
            let response = crate::sdk_command::describe_at(
                path,
                options.n_place,
                Duration::from_secs(10),
                Some(&options.workdir),
                &exec,
            )?;
            let (describe, identity) = Describe::read_with_identity(&response)?;
            (Some(Arc::new(describe)), identity)
        } else {
            if !hirsel_launch::is_executable(&file) {
                return Err("missing native launch metadata".into());
            }
            file.rewind()?;
            let identity = ContentHash::of_stream(
                "hirsel.dev.program.v1",
                file.metadata()?.len(),
                |mut out| io::copy(&mut file, &mut out).map(|_| ()),
            )?;
            (None, identity.0)
        };
        Ok(Self {
            reference: ImageRef {
                number,
                identity,
                root_limit,
                build: None,
            },
            describe,
            packed: None,
            exec,
        })
    }

    pub(super) fn is_place(&self) -> bool {
        self.describe.is_some() || self.packed.is_some()
    }

    pub(super) fn same_executable(&self, candidate: &Self) -> bool {
        match (&self.packed, &candidate.packed) {
            (Some(active), Some(next)) => return active.digest == next.digest,
            (None, None) => {}
            _ => return false,
        }
        match (&self.describe, &candidate.describe) {
            (Some(active), Some(next)) => active.digest == next.digest,
            (None, None) => self.reference.identity == candidate.reference.identity,
            _ => false,
        }
    }
}

impl Image {
    fn module(
        module: DevModule,
        admission: DevAdmission,
        number: u64,
        root_limit: u64,
    ) -> Result<Self, String> {
        let (image, recipe, target) = module.bind(admission)?;
        let packed = Stageable {
            digest: image.digest,
            revision: recipe.factory.revision.0.to_vec(),
            target,
            schema: recipe.schema,
            host: Some(image),
        };
        Ok(Self {
            reference: ImageRef {
                number,
                identity: UNREPORTED,
                root_limit,
                build: None,
            },
            describe: None,
            packed: Some(packed),
            exec: Vec::new(),
        })
    }

    /// Take the Describe a packed Place reported: its release identity and digest.
    pub(super) fn reported(&mut self, describe: &[u8]) -> Result<(), Error> {
        let (describe, identity) = Describe::read_with_identity(describe)?;
        if self.reference.identity != UNREPORTED && self.reference.identity != identity {
            return Err("the Place reported another release identity".into());
        }
        self.reference.identity = identity;
        self.describe = Some(Arc::new(describe));
        Ok(())
    }
}

impl<'a> Supervisor<'a> {
    pub(super) fn admit_module(&self, root: ContentHash) -> Admission {
        let mut frames = self.admission.borrow_mut();
        DevAdmission::check(
            self.options.compiler,
            self.directory.code(),
            root,
            (!self.options.no_reload).then_some(&mut *frames),
        )
        .map(Box::new)
    }

    fn reopen_module(&self, path: PathBuf, number: u64, root_limit: u64) -> Result<Image, Error> {
        let module = DevModule::open(path)?;
        let admission = *self.admit_module(module.root())?;
        Ok(Image::module(module, admission, number, root_limit)?)
    }

    /// The image of generation `number`: a Place module dev's pack host serves, or an
    /// executable.
    pub(super) fn load(&self, number: u64, root_limit: u64) -> Result<Image, Error> {
        let path = self.directory.image(number);
        let file = fs::File::open(&path)?;
        if hirsel_launch::is_place(&file) || hirsel_launch::is_executable(&file) {
            let exec = sources(&self.options.server)
                .map(|inputs| self.options.exec_args(&inputs))
                .unwrap_or_else(|_| self.options.exec.clone());
            return Image::read(&path, self.options, number, root_limit, exec);
        }
        self.reopen_module(path, number, root_limit)
    }

    /// The admitted image of `image`'s Place module, which dev's launcher serves.
    pub(super) fn host_image(&self, image: &mut Image) -> Result<crate::launcher::Image, Error> {
        let stageable = image.packed.as_mut().expect("packed image");
        if let Some(host) = stageable.host.take() {
            return Ok(host);
        }
        let path = self.directory.image(image.reference.number);
        let mut found =
            self.reopen_module(path, image.reference.number, image.reference.root_limit)?;
        let found = found.packed.take().and_then(|found| found.host);
        found.ok_or_else(|| "the Place module was not admitted".into())
    }

    pub(super) fn ensure_place_launcher(&mut self) -> Result<(), Error> {
        if self.packed.is_none() {
            self.directory.verify_path()?;
            self.packed = Some(Packed::start(
                self.options.compiler,
                &self.directory.store.join("fleet"),
                &self.directory.store.join("app"),
                &self.listener,
                crate::launcher::place_key(&self.options.name),
                &self.options.workdir,
                self.options.platform_host.as_deref(),
                self.options.timing,
                self.options.retired_code_bytes,
                self.telemetry.clone(),
                stopped,
            )?);
        }
        Ok(())
    }

    fn launch_image(&self, image: &mut Image) -> Result<crate::launcher::Image, Error> {
        if image.packed.is_some() {
            self.host_image(image)
        } else {
            let path = self.directory.image(image.reference.number);
            Ok(crate::launcher::Image::dev_executable(
                &path,
                self.options.n_place,
                image.exec.clone(),
            )?)
        }
    }

    pub(super) fn open_catalogued(
        &mut self,
        image: &mut Image,
        store: Option<StoreId>,
        version: Option<u64>,
    ) -> Result<Open, Error> {
        self.directory.verify_path()?;
        self.ensure_place_launcher()?;
        let host = self.launch_image(image)?;
        let expected = image.reference.identity;
        let n_place = self.options.n_place;
        let check = |version: Option<u64>, store: Option<StoreId>| {
            move |ready: &PlaceReady| -> Result<(), Error> {
                let (_, identity) = Describe::read_with_identity(&ready.describe)?;
                if expected != UNREPORTED && identity != expected {
                    return Err("the Place opened another release".into());
                }
                ready.check_registration(version, store, n_place, identity)
            }
        };
        let arguments = &self.options.arguments;
        let mut opened = self.packed.as_mut().expect("launched Catalog").open(
            host,
            arguments,
            (store, version.unwrap_or(0)),
            check(version, store),
            stopped,
        )?;
        if matches!(opened, Packing::Refused(HostReply::Deposed(..))) && !stopped() {
            // A lost predecessor install may have advanced the Catalog's own claim.
            let host = self.launch_image(image)?;
            opened = self.packed.as_mut().expect("launched Catalog").open(
                host,
                arguments,
                (store, version.unwrap_or(0)),
                check(version, store),
                stopped,
            )?;
        }
        if version.is_none()
            && let Packing::Refused(HostReply::Current(current, read)) = &opened
            && let Ok(found) = CurrentStore::read(read)
            && store.is_none_or(|store| store == found.id)
            && (expected == UNREPORTED || found.binding == expected)
        {
            let (current, id) = (*current, found.id);
            let host = self.launch_image(image)?;
            let reopened = self.packed.as_mut().expect("launched Catalog").open(
                host,
                arguments,
                (Some(id), current),
                check(Some(current), Some(id)),
                stopped,
            )?;
            // Keep the first refusal if the probe cannot prove the binding it opened.
            if !matches!(reopened, Packing::Refused(_)) {
                opened = reopened;
            }
        }
        Ok(match opened {
            Packing::Ready(ready) => {
                image.reported(&ready.describe)?;
                Open::Ready(None, Some(ready))
            }
            Packing::Refused(reply) => Open::Refused(reply),
            Packing::Unproved(why) => Open::Unproved(why),
        })
    }

    /// Stage `candidate` in the serving packed Place and publish it: the edit path.
    pub(super) fn stage(
        &mut self,
        mut candidate: Image,
        mut generation: directory::Generation<'a>,
    ) -> Result<(), Error> {
        let active = self.active.as_ref().expect("a packed Place serves");
        let Some(proof) = active.proof.clone() else {
            return Err("the packed Place has no open report".into());
        };
        let old = active.image.reference;
        let store = (proof.store_hi, proof.store_lo);
        let active_schema = active.image.packed.as_ref().expect("packed head").schema;
        let stageable = candidate.packed.as_ref().expect("packed candidate");
        // A resident Runner keeps the schema function and handles of its open Store.
        if stageable.schema != active_schema {
            return self.migrate(
                candidate,
                generation,
                (store, proof.version, old.identity),
                Some(old),
            );
        }
        let facts = (stageable.revision.clone(), stageable.target.clone());
        let digest = stageable.digest;
        let pending = Pending {
            old: Some(old),
            predecessor: old.identity,
            new: candidate.reference,
            store,
            installed: None,
        };
        let host = self.host_image(&mut candidate)?;
        self.locator.pending = Some(pending);
        self.directory.save(&self.locator)?;
        generation.preserve();
        self.current.lock().unwrap().switching(true);
        let packed = self.packed.as_mut().expect("a packed Place serves");
        let staged = packed.stage(host, facts, (store, proof.version, old.identity), stopped);
        let staged = staged.unwrap_or_else(|error| PackedStage::Unproved(error.to_string()));
        match staged {
            PackedStage::Staged(version, describe) => {
                if version <= proof.version {
                    return self.recover_stage(pending, "the stage reported another activation");
                }
                if let Err(error) = candidate.reported(&describe) {
                    return self.recover_stage(pending, error);
                }
                let pending = Pending {
                    new: candidate.reference,
                    installed: Some(version),
                    ..pending
                };
                self.locator.pending = Some(pending);
                self.directory.save(&self.locator)?;
                if stopped() {
                    return Ok(());
                }
                if let Err(error) = packed.publish(digest, stopped) {
                    return self.recover_stage(pending, error);
                }
                hirsel_meter::trace::mark("resident published");
                let proof = PlaceReady {
                    version,
                    release: digest.to_vec(),
                    describe,
                    ..proof
                };
                self.serve(candidate, None, Some(proof), None)
            }
            PackedStage::Refused(reply) => {
                if let HostReply::InstallRefused(reason) = &reply {
                    self.control.failed(super::control::Cause::InstallRefused {
                        reason: reason.clone(),
                    });
                }
                self.reject_candidate(
                    candidate.reference.number,
                    "stage refused",
                    format!("{reply:?}"),
                )
            }
            PackedStage::Cold => {
                self.current.lock().unwrap().switching(false);
                self.migrate(
                    candidate,
                    generation,
                    (store, proof.version, old.identity),
                    Some(old),
                )
            }
            PackedStage::Unproved(why) => self.recover_stage(pending, why),
        }
    }

    pub(super) fn reject_candidate(
        &mut self,
        number: u64,
        reason: &'static str,
        detail: impl std::fmt::Display,
    ) -> Result<(), Error> {
        self.current.lock().unwrap().switching(false);
        self.locator.pending = None;
        self.directory.save(&self.locator)?;
        self.directory.discard(number)?;
        self.broken(reason, detail);
        Ok(())
    }

    fn recover_stage(
        &mut self,
        pending: Pending,
        detail: impl std::fmt::Display,
    ) -> Result<(), Error> {
        self.stop_place()?;
        self.broken("stage outcome uncertain", detail);
        if !stopped() {
            self.recover(pending, None)?;
        }
        Ok(())
    }

    /// The image a build wrote at `path`: a Place module dev's pack host serves, an
    /// executable, or, for a Place that serves in a process of its own, the executable
    /// `program_args` build in its place.
    pub(super) fn candidate(
        &mut self,
        number: u64,
        path: &Path,
        program_args: &[String],
        root_limit: u64,
        (mut build, admission): (Option<ContentHash>, Option<Admission>),
        exec: Vec<String>,
    ) -> Result<Image, Error> {
        let file = fs::File::open(path)?;
        let executable = hirsel_launch::is_executable(&file) || hirsel_launch::is_place(&file);
        drop(file);
        if !executable {
            let admission = admission.ok_or("the compiler did not announce the module release")?;
            let module = DevModule::open(path.to_owned())?;
            match admission {
                Ok(admission) => {
                    let mut image = Image::module(module, *admission, number, root_limit)?;
                    image.reference.build = build;
                    return Ok(image);
                }
                Err(why) => {
                    eprintln!("hirsel dev: the Place serves in its own process: {why}");
                    build = self.compile_executable(program_args)?;
                }
            }
        }
        let mut image = Image::read(path, self.options, number, root_limit, exec)?;
        image.reference.build = build;
        Ok(image)
    }

    /// Build the cycle's sources as an executable with `args`.
    pub(super) fn compile_executable(
        &mut self,
        args: &[String],
    ) -> Result<Option<ContentHash>, Error> {
        use compiler::{RequestKind, ResultKind};
        match self.compile(args, RequestKind::Build(None))?.0 {
            ResultKind::Built(key) => Ok(key),
            ResultKind::Failed(Some(diagnostic)) => {
                self.compiler_refused(diagnostic);
                Err("the compiler did not build the executable".into())
            }
            _ => Err("the compiler did not build the executable".into()),
        }
    }
}
