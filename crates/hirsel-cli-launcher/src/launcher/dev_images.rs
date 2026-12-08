use super::{Artifact, BTreeMap, BTreeSet, Image, ImageFile, Images, io};
use std::{fs::File, path::Path};

impl Image {
    pub fn dev_executable(path: &Path, n_place: u64) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut hash = hirsel_core_ids::sha256::Sha256Writer::default();
        io::copy(&mut file, &mut hash)?;
        let digest = hash.finish();
        let services = hirsel_launch::read_services(&file)?;
        Ok(Self {
            sealed: Vec::new(),
            artifact: Artifact::Executable {
                path: path.to_owned(),
                file: ImageFile::Verified(file),
            },
            services,
            digest,
            assembly: digest,
            recipe: None,
            n_place,
            place: true,
            recording: false,
            prefix: Vec::new(),
            edge: None,
            env: None,
        })
    }
}

/// What dev's launcher serves: the packed images of the member's Place, by assembly. A
/// dev image's assembly is its module digest.
#[derive(Clone, Default)]
pub(super) struct DevImages(std::rc::Rc<std::cell::RefCell<BTreeMap<[u8; 32], Image>>>);

impl DevImages {
    pub(super) fn insert(&self, image: Image) {
        self.0.borrow_mut().insert(image.digest, image);
    }

    /// Keep only the image at `digest`.
    pub(super) fn retain(&self, digest: [u8; 32]) {
        self.0.borrow_mut().retain(|kept, _| *kept == digest);
    }
}

impl Images for DevImages {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        self.for_image(assembly)
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        self.0
            .borrow()
            .get(&digest)
            .and_then(Image::copy)
            .ok_or_else(|| "dev holds no packed image with this digest".into())
    }

    fn collect(
        &self,
        _: &BTreeSet<[u8; 32]>,
        _: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
        _: &mut dyn FnMut(),
    ) -> io::Result<u64> {
        Ok(0)
    }
}
