use super::{Executable, Image, Metadata};

impl Metadata {
    pub fn in_process_embed(
        digest: Option<[u8; 32]>,
        target: &str,
        n_place: u64,
        input_bytes: u64,
    ) -> Self {
        let executable = digest
            .map(Executable::Digest)
            .unwrap_or_else(|| Executable::Unavailable("embedded, not supplied".into()));
        let mut meta = Self::with_image(Image::Ready(executable), target, n_place, false);
        meta.n_place_explicit = true;
        meta.embed_input_bytes = Some(input_bytes);
        meta
    }

    pub fn is_embedded(&self) -> bool {
        self.embed_input_bytes.is_some()
    }
}
