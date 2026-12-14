use super::{Artifact, BTreeMap, BTreeSet, Image, ImageFile, Images, io};
use std::{fs::File, path::Path};

impl Image {
    pub fn dev_executable(path: &Path, n_place: u64, prefix: Vec<String>) -> io::Result<Self> {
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
            prefix,
            edge: None,
            env: None,
        })
    }
}

/// What dev's launcher serves: the packed images of each member's Place, by assembly. A dev
/// image's assembly is its module digest. Each member holds the digests it serves or is
/// starting; an image no member holds is dropped.
#[derive(Clone, Default)]
pub(super) struct DevImages(std::rc::Rc<std::cell::RefCell<Held>>);

#[derive(Default)]
pub(super) struct Held {
    images: BTreeMap<[u8; 32], Image>,
    members: BTreeMap<String, BTreeSet<[u8; 32]>>,
}

impl Held {
    fn drop_unheld(&mut self) {
        let members = &self.members;
        self.images
            .retain(|digest, _| members.values().any(|held| held.contains(digest)));
    }
}

impl DevImages {
    pub(super) fn insert(&self, member: &str, image: Image) {
        let mut held = self.0.borrow_mut();
        held.members
            .entry(member.to_owned())
            .or_default()
            .insert(image.digest);
        held.images.insert(image.digest, image);
    }

    pub(super) fn remove(&self, member: &str, digest: [u8; 32]) {
        let mut held = self.0.borrow_mut();
        if let Some(digests) = held.members.get_mut(member) {
            digests.remove(&digest);
        }
        held.drop_unheld();
    }

    /// Keep only the image at `digest` for `member`.
    pub(super) fn retain(&self, member: &str, digest: [u8; 32]) {
        let mut held = self.0.borrow_mut();
        held.members
            .insert(member.to_owned(), BTreeSet::from([digest]));
        held.drop_unheld();
    }
}

impl Images for DevImages {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        self.for_image(assembly)
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        self.0
            .borrow()
            .images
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
