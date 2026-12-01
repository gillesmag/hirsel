use hirsel_core_ids::ContentHash;
use hirsel_native_link::native_debug::{Identity, dsym};
use std::{fs::File, io, path::Path, sync::Arc};

/// Write the bundle at `target` for `image` from `debug`, the
/// detached debug object whose `.debug_*` sections it carries.
fn write_dsym(target: &Path, image: &[u8], debug: &[u8]) -> io::Result<()> {
    let bytes = dsym(image, debug)?;
    let dwarf = target.parent().unwrap();
    let contents = dwarf.parent().and_then(Path::parent).unwrap();
    std::fs::create_dir_all(dwarf)?;
    let identifier = target.file_name().unwrap_or_default().to_string_lossy();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>CFBundleDevelopmentRegion</key>\n\t<string>English</string>\n\
         \t<key>CFBundleIdentifier</key>\n\t<string>com.apple.xcode.dsym.{identifier}</string>\n\
         \t<key>CFBundleInfoDictionaryVersion</key>\n\t<string>6.0</string>\n\
         \t<key>CFBundlePackageType</key>\n\t<string>dSYM</string>\n\
         \t<key>CFBundleSignature</key>\n\t<string>????</string>\n\
         \t<key>CFBundleShortVersionString</key>\n\t<string>1.0</string>\n\
         \t<key>CFBundleVersion</key>\n\t<string>1</string>\n\
         </dict>\n</plist>\n"
    );
    for (path, bytes) in [
        (contents.join("Info.plist"), plist.as_bytes()),
        (target.to_owned(), &bytes[..]),
    ] {
        let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        crate::store::write_bounded(&mut staged, &[bytes])?;
        staged.persist(path).map_err(|e| e.error)?;
    }
    Ok(())
}

fn deliver(path: &Path, image: &[u8], debug: &[u8], source: Option<&File>) -> io::Result<()> {
    // The debug object records the image's identity; hashing the image again
    // would only find it.
    let recorded = object::File::parse(debug).map_err(io::Error::other)?;
    let identity = match Identity::recorded(&recorded)? {
        Some(identity) => identity,
        None => Identity::of(
            &object::File::parse(image).map_err(io::Error::other)?,
            image,
        )?,
    };
    let target = identity.path(path);
    if let Identity::Uuid(_) = identity {
        return write_dsym(&target, image, debug);
    }
    let parent = target.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    crate::executable::fill(staged.as_file_mut(), debug, source)?;
    staged.persist(target).map_err(|e| e.error)?;
    Ok(())
}

/// A linked executable and its detached debug file: in a content store, two
/// blobs named, in that order, by the record under the link key.
pub(crate) struct NativeImage {
    pub(crate) private_variants: usize,
    pub(crate) bytes: Arc<Vec<u8>>,
    pub(crate) debug: Vec<u8>,
    /// The blobs the checked bytes were read from or written to, which
    /// delivery reflinks: whatever later replaces or evicts their names,
    /// these files hold those bytes. None before the image is stored.
    blobs: Option<[File; 2]>,
}

impl NativeImage {
    pub(crate) fn new(bytes: Arc<Vec<u8>>, debug: Vec<u8>, private_variants: usize) -> Self {
        Self {
            bytes,
            debug,
            private_variants,
            blobs: None,
        }
    }

    /// The image under `key` when its record and both blobs check: a blob
    /// damaged, or swapped for another's, is a miss, and the build links
    /// again.
    pub(crate) fn load(store: &crate::Store, key: ContentHash) -> io::Result<Option<Self>> {
        let _phase = crate::meter::trace::span("executable cache probe");
        let Some((private_variants, image, detached)) =
            store.get(key)?.and_then(|bytes| crate::decode(&bytes))
        else {
            return Ok(None);
        };
        let Some((bytes, image)) = store.open_blob(image)? else {
            return Ok(None);
        };
        let Some((debug, detached)) = store.open_blob(detached)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            bytes: Arc::new(bytes),
            debug,
            private_variants,
            blobs: Some([image, detached]),
        }))
    }

    pub(crate) fn publish(&mut self, store: &crate::Store, key: ContentHash) -> io::Result<()> {
        let _phase = crate::meter::trace::span("executable cache publication");
        let bares = {
            let _digest = crate::meter::trace::span("executable digest");
            [
                crate::store::Bare::of(&self.bytes),
                crate::store::Bare::of(&self.debug),
            ]
        };
        let image = store.write_blob(bares[0], &self.bytes)?;
        let detached = store.write_blob(bares[1], &self.debug)?;
        store.put_keyed(
            key,
            &crate::encode(&(self.private_variants, bares[0], bares[1]))?,
        )?;
        self.blobs = Some([image, detached]);
        Ok(())
    }

    pub fn deliver(&self, path: &Path) -> io::Result<()> {
        let _phase = crate::meter::trace::span("output delivery");
        let [image, detached] = match &self.blobs {
            Some([image, detached]) => [Some(image), Some(detached)],
            None => [None, None],
        };
        // A slab script (crate::slab) has no debug file.
        if !self.debug.is_empty() {
            deliver(path, &self.bytes, &self.debug, detached)?;
        }
        crate::executable::deliver(path, &self.bytes, image)
    }
}
