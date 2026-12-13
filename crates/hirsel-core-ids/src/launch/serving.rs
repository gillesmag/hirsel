use super::{Executable, Image, LaunchClass, LaunchRoom, Metadata, exchange};

impl Metadata {
    pub fn serving_fields(&self) -> Vec<u8> {
        fn bytes(out: &mut Vec<u8>, data: &[u8]) {
            out.extend_from_slice(
                &u32::try_from(data.len())
                    .expect("launch field fits the value codec")
                    .to_le_bytes(),
            );
            out.extend_from_slice(data);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&self.n_place.to_le_bytes());
        out.push(u8::from(self.n_place_explicit));
        bytes(
            &mut out,
            self.revision.as_ref().map_or(&[], |r| r.as_slice()),
        );
        match (self.digest(), self.asset_generation) {
            (digest, Some(assets)) if !digest.is_empty() => {
                let mut image = [0; 64];
                image[..32].copy_from_slice(digest);
                image[32..].copy_from_slice(&assets);
                bytes(&mut out, &image);
            }
            (digest, _) => bytes(&mut out, digest),
        }
        bytes(&mut out, self.target.as_bytes());
        out.push(u8::from(self.wake));
        out.extend_from_slice(&self.idle_ms.to_le_bytes());
        out.extend_from_slice(&u32::from(self.store_id.is_some()).to_le_bytes());
        if let Some((hi, lo)) = self.store_id {
            out.extend_from_slice(&hi.to_le_bytes());
            out.extend_from_slice(&lo.to_le_bytes());
        }
        out.extend_from_slice(&self.witness.unwrap_or(0).to_le_bytes());
        bytes(&mut out, &self.move_envelope);
        out.extend_from_slice(&self.serving_generation.to_le_bytes());
        out.push(u8::from(self.seated));
        out.push(u8::from(self.has_places));
        out.extend_from_slice(
            &u32::try_from(self.classes.len())
                .expect("launch classes fit the value codec")
                .to_le_bytes(),
        );
        for class in &self.classes {
            class.encode_into(&mut out);
        }
        bytes(&mut out, &self.retention);
        out.extend_from_slice(&self.source_window.get().to_le_bytes());
        if self.hub_bindings.is_empty() {
            out.extend_from_slice(&[0; 12]);
        } else {
            out.extend_from_slice(&self.hub_bindings);
        }
        out
    }

    /// Strict inverse of [`Self::serving_fields`]; fields outside it keep `Metadata::source` defaults.
    pub fn from_serving_fields(bytes: &[u8]) -> Option<Self> {
        let mut c = Cursor(bytes);
        let n_place = c.u64()?;
        let n_place_explicit = c.flag()?;
        let revision = match c.field()? {
            [] => None,
            r => Some(<[u8; 32]>::try_from(r).ok()?),
        };
        let image = c.field()?;
        let (digest, assets) = image.split_at(image.len().min(32));
        let executable = match digest {
            [] => Executable::Unavailable("the serving fields carry no image".into()),
            d => Executable::Digest(<[u8; 32]>::try_from(d).ok()?),
        };
        let asset_generation = match assets {
            [] => None,
            d => Some(<[u8; 32]>::try_from(d).ok()?),
        };
        let target = c.text()?;
        let wake = c.flag()?;
        let idle_ms = c.u64()?;
        let store_id = match c.u32()? {
            0 => None,
            1 => Some((c.u64()?, c.u64()?)),
            _ => return None,
        };
        let witness = Some(c.u64()?).filter(|&w| w != 0);
        let move_envelope = c.field()?.to_vec();
        let serving_generation = c.u64()?;
        let seated = c.flag()?;
        let has_places = c.flag()?;
        let classes = (0..c.u32()?)
            .map(|_| c.class())
            .collect::<Option<Vec<_>>>()?;
        let retention = c.field()?.to_vec();
        let source_window = exchange::SourceWindow::from_installed(c.u32()?)?;
        let hub_bindings = match c.0 {
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] => Vec::new(),
            [1, 0, 0, 0, ..] => c.0.to_vec(),
            _ => return None,
        };
        let mut launch = Self::with_image(Image::Ready(executable), &target, n_place, false);
        launch.n_place_explicit = n_place_explicit;
        launch.revision = revision;
        launch.asset_generation = asset_generation;
        launch.wake = wake;
        launch.idle_ms = idle_ms;
        launch.store_id = store_id;
        launch.witness = witness;
        launch.move_envelope = move_envelope;
        launch.serving_generation = serving_generation;
        launch.seated = seated;
        launch.has_places = has_places;
        launch.classes = classes;
        launch.retention = retention;
        launch.source_window = source_window;
        launch.hub_bindings = hub_bindings;
        Some(launch)
    }
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }

    fn flag(&mut self) -> Option<bool> {
        match self.take::<1>()? {
            [0] => Some(false),
            [1] => Some(true),
            _ => None,
        }
    }

    fn field(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.field()?.to_vec()).ok()
    }

    fn class(&mut self) -> Option<LaunchClass> {
        Some(LaunchClass {
            param: self.u32()?,
            tag: self.field()?.try_into().ok()?,
            bound: self.u32()?,
            fence: self.field()?.to_vec(),
            key_bytes: self.u64()?,
            seed_bytes: self.u64()?,
            front_origin: self.text()?,
            name: self.text()?,
            incarnation: self.u64()?,
            room: match self.u32()? {
                0 => LaunchRoom::Pool(self.text()?),
                1 => LaunchRoom::Process,
                2 => LaunchRoom::ScopedPool(self.u32()?),
                _ => return None,
            },
            tenant: self.text()?,
            hub: (self.text()?, self.u64()?),
        })
    }
}
