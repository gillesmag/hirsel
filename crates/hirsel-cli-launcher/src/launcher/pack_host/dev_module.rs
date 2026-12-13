//! A dev build supplies the recipe before the module exists. Join the two
//! only when the finished module names the independently admitted release.
use super::{
    CodeStore, ContentHash, File, ObjectRef, PathBuf, admit_packed, dev_pack_service_refusal,
};
use crate::launcher::{Artifact, Image, PackedRelease, sealed};
use hirsel_core_driver::code_admission::{DevFrames, limits};
use hirsel_core_ids::CompilerIdentity;

pub struct DevAdmission {
    code: PathBuf,
    root: ObjectRef,
    decoded_bytes: u64,
    n_place: u64,
    services: hirsel_launch::Services,
    sealed: Vec<sealed::Entry>,
    recipe: hirsel_mod::ServingRecipe,
    target: String,
}

impl DevAdmission {
    /// Check the root in the supervisor's own store at its stored length.
    pub fn check(
        identity: CompilerIdentity,
        code: PathBuf,
        hash: ContentHash,
        frames: Option<&mut DevFrames>,
    ) -> Result<Self, String> {
        let root = CodeStore::new(&code)
            .open(hirsel_core_driver::code_store::ObjectKind::Recipe, hash)
            .map(|recipe| ObjectRef {
                hash,
                len: recipe.len(),
            })
            .map_err(|e| format!("recipe: {e}"))?;
        let decoded_bytes = limits::control_limits().decoded_bytes as u64;
        let (release, plan) = admit_packed(identity, &code, root, decoded_bytes, frames)
            .map_err(|error| error.to_string())?;
        let services = hirsel_core_driver::native_entry::launch_config::services(&plan);
        if let Some(why) = dev_pack_service_refusal(&services) {
            return Err(why.into());
        }
        let recipe = release
            .serving_recipe()
            .map_err(|e| e.to_string())?
            .ok_or("the release is no Place")?;
        Ok(Self {
            code,
            root,
            decoded_bytes,
            n_place: release.recipe().launch.n_place,
            services,
            sealed: sealed::Entry::packed_recipe(&release.recipe().launch.grants)
                .map_err(|e| e.to_string())?,
            recipe,
            target: plan.target,
        })
    }
}

/// The launcher names the module by its head and block table. The pack host
/// verifies the blocks against this digest on open.
pub struct DevModule {
    path: PathBuf,
    root: ContentHash,
    digest: [u8; 32],
}

impl DevModule {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let (header, digest) = File::open(&path)
            .map_err(hirsel_mod::Refused::from)
            .and_then(|file| hirsel_mod::named(&file))
            .map_err(|e| format!("module: {e:?}"))?;
        Ok(Self {
            path,
            root: header.coreir,
            digest: digest.0,
        })
    }

    pub fn root(&self) -> ContentHash {
        self.root
    }

    pub fn bind(
        self,
        admission: DevAdmission,
    ) -> Result<(Image, hirsel_mod::ServingRecipe, String), String> {
        if self.root != admission.root.hash {
            return Err("the module names another release".into());
        }
        let image = Image {
            digest: self.digest,
            n_place: admission.n_place,
            place: true,
            sealed: admission.sealed,
            artifact: Artifact::Packed(PackedRelease {
                code: admission.code,
                root: admission.root,
                decoded_bytes: admission.decoded_bytes,
                module: self.path,
            }),
            services: admission.services,
            assembly: self.digest,
            recipe: (self.root.0 != [0; 32]).then_some(self.root.0),
            recording: false,
            prefix: Vec::new(),
            edge: None,
            env: None,
        };
        Ok((image, admission.recipe, admission.target))
    }
}
