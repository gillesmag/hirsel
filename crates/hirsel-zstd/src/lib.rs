//! Zstandard frames that record their content size, and the one way to read
//! them back: never past a byte cap the caller names. A frame's header is
//! input, so its recorded size bounds nothing until it is checked against
//! that cap, before anything is allocated for it.
#[cfg(test)]
hirsel_guard::install!();

use std::fmt;
use std::io;
use zstd_safe::{CCtx, CParameter};

/// One frame of `bytes` at `level`, recording its content size.
pub fn encode(bytes: &[u8], level: i32) -> io::Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(zstd_safe::compress_bound(bytes.len()));
    zstd_safe::compress(&mut frame, bytes, level)
        .map_err(|code| io::Error::other(zstd_safe::get_error_name(code)))?;
    Ok(frame)
}

/// A reusable encoder whose frames record their content size.
pub struct Encoder(CCtx<'static>);

impl Encoder {
    /// An encoder at `level`, with its window at `window_log` when given.
    pub fn new(level: i32, window_log: Option<u32>) -> Result<Self, String> {
        let mut context = CCtx::try_create().ok_or("could not allocate a Zstandard encoder")?;
        let window = window_log.map(CParameter::WindowLog);
        for parameter in [
            CParameter::CompressionLevel(level),
            CParameter::ContentSizeFlag(true),
        ]
        .into_iter()
        .chain(window)
        {
            context
                .set_parameter(parameter)
                .map_err(zstd_safe::get_error_name)?;
        }
        Ok(Self(context))
    }

    /// Replace `frame` with one frame of `bytes`.
    pub fn encode_into(&mut self, frame: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
        frame.clear();
        frame.reserve(zstd_safe::compress_bound(bytes.len()));
        self.0
            .compress2(frame, bytes)
            .map_err(zstd_safe::get_error_name)?;
        Ok(())
    }
}

/// Why a frame is not read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refused {
    /// The frame's header records no content size.
    NoSize,
    /// The frame records more content than the reader admits.
    OverCap { recorded: u64, max: usize },
    /// The frame is not valid Zstandard, or does not hold what it records.
    Invalid(&'static str),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSize => f.write_str("a Zstandard frame records no content size"),
            Self::OverCap { recorded, max } => write!(
                f,
                "a Zstandard frame records {recorded} bytes, over the limit of {max}"
            ),
            Self::Invalid(why) => write!(f, "an invalid Zstandard frame: {why}"),
        }
    }
}

impl std::error::Error for Refused {}

impl From<Refused> for io::Error {
    fn from(refused: Refused) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, refused)
    }
}

/// The content size `frame` records, when it records one of at most `max`.
pub fn recorded_size(frame: &[u8], max: usize) -> Result<usize, Refused> {
    let recorded = zstd_safe::get_frame_content_size(frame)
        .map_err(|_| Refused::Invalid("no frame header"))?
        .ok_or(Refused::NoSize)?;
    usize::try_from(recorded)
        .ok()
        .filter(|&size| size <= max)
        .ok_or(Refused::OverCap { recorded, max })
}

/// Decode `frame`, whose recorded size [`recorded_size`] returned as `size`,
/// into `out`, which the caller has emptied and reserved `size` bytes in.
/// Decoding never grows `out`: a frame holding more than `size` is refused.
pub fn decode_into(out: &mut Vec<u8>, frame: &[u8], size: usize) -> Result<(), Refused> {
    debug_assert!(out.is_empty() && out.capacity() >= size);
    zstd_safe::decompress(&mut *out, frame).map_err(|code| {
        out.clear();
        Refused::Invalid(zstd_safe::get_error_name(code))
    })?;
    if out.len() != size {
        out.clear();
        return Err(Refused::Invalid("content differs from its recorded size"));
    }
    Ok(())
}

/// The content of `frame`, when it records a size of at most `max` and holds
/// exactly that.
pub fn decode_bounded(frame: &[u8], max: usize) -> Result<Vec<u8>, Refused> {
    let size = recorded_size(frame, max)?;
    let mut out = Vec::with_capacity(size);
    decode_into(&mut out, frame, size)?;
    Ok(out)
}

/// A frame header (RFC 8878 §3.1.1) that records `size` bytes of content,
/// followed by one empty last raw block: a frame whose header lies.
#[doc(hidden)]
pub fn forged_frame(size: u64) -> Vec<u8> {
    // Magic, then a descriptor with an 8-byte content size field (bits 7-6 =
    // 3) and the single-segment flag (bit 5), so no window descriptor.
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0xe0];
    frame.extend_from_slice(&size.to_le_bytes());
    // Block header: last block, raw, size 0.
    frame.extend_from_slice(&[0x01, 0x00, 0x00]);
    frame
}

#[cfg(test)]
mod frame_laws {
    use super::*;

    #[test]
    fn a_frame_is_read_up_to_its_cap_and_refused_past_it() {
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let frame = encode(&bytes, 3).unwrap();
        assert_eq!(decode_bounded(&frame, bytes.len()).unwrap(), bytes);
        assert_eq!(
            decode_bounded(&frame, bytes.len() - 1),
            Err(Refused::OverCap {
                recorded: bytes.len() as u64,
                max: bytes.len() - 1
            })
        );
    }

    #[test]
    fn a_header_recording_a_terabyte_allocates_nothing() {
        // Without the cap the reader reserved the recorded size before
        // decoding a byte: a 16-byte frame asked for 1 TiB.
        let frame = forged_frame(1 << 40);
        assert_eq!(
            decode_bounded(&frame, 64 << 20),
            Err(Refused::OverCap {
                recorded: 1 << 40,
                max: 64 << 20
            })
        );
        // Within the cap the same lie is caught when its content runs short.
        let frame = forged_frame(16);
        assert!(matches!(
            decode_bounded(&frame, 64),
            Err(Refused::Invalid(_))
        ));
    }

    #[test]
    fn a_frame_without_a_recorded_size_is_refused() {
        // Single-segment off, no content size field: descriptor 0, then a
        // window descriptor and an empty last raw block.
        let frame = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00, 0x01, 0x00, 0x00];
        assert_eq!(decode_bounded(&frame, 64), Err(Refused::NoSize));
        assert!(matches!(
            decode_bounded(b"not a zstd frame", 64),
            Err(Refused::Invalid(_))
        ));
    }
}
