use super::*;

impl Library {
    pub fn read_frame(reader: impl Read, len: Option<u64>) -> Result<(Root, Self), String> {
        Self::read_frame_observed(reader, len, None, |_, _, _| {})
    }

    pub fn read_frame_pinned(
        reader: impl Read,
        len: Option<u64>,
        expected: Root,
    ) -> Result<Self, String> {
        Self::read_frame_observed(reader, len, Some(expected), |_, _, _| {})
            .map(|(_, library)| library)
    }

    pub(super) fn read_frame_observed(
        reader: impl Read,
        len: Option<u64>,
        expected: Option<Root>,
        observe: impl FnMut(&Vec<u8>, usize, &DCtx<'_>),
    ) -> Result<(Root, Self), String> {
        if len.is_some_and(|len| len > FRAME_LIMIT as u64) {
            return Err("compressed frame exceeds 65 MiB".into());
        }
        let mut decoder = DCtx::try_create().ok_or("could not allocate a Zstandard decoder")?;
        decoder
            .set_parameter(DParameter::WindowLogMax(WINDOW_LOG))
            .map_err(zstd_safe::get_error_name)?;
        let (root, encoded) = entry(
            reader.take(FRAME_LIMIT as u64 + 1),
            len.map(|len| len as usize),
            &mut 0,
            ARCHIVE_LIMIT,
            &mut decoder,
            observe,
        )?;
        if let Some(expected) = expected
            && expected != root
        {
            return Err(format!(
                "registry frame has root {root}, expected {expected}"
            ));
        }
        Ok((root, decode_verified(root, encoded, false)?))
    }
}
