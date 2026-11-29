//! STAGE commits and fork observations the store crash laws report on stdout.
use super::{Bridge, Op};

/// A writer COMMIT the live read law stages through stdout ("STAGE").
/// It lands as the reader takes the terminal segment's fence: a writer
/// that completed and released the fence, its bytes not yet durable (BL13).
pub(super) struct StagedCommit {
    pub(super) segment: String,
    pub(super) at: usize,
    pub(super) frame: Vec<u8>,
    /// With an END image: write and sync both. Without: write the frame
    /// unsynced.
    pub(super) end: Option<Vec<u8>>,
    pub(super) takes_until_commit: u8,
}

impl StagedCommit {
    pub(super) fn parse(raw: &[u8]) -> Self {
        let boundary = match raw[0] {
            0 | 2 => false,
            1 => true,
            _ => panic!("unknown STAGE scenario"),
        };
        let at = u64::from_le_bytes(raw[1..9].try_into().unwrap()) as usize;
        let name_len = raw[9] as usize;
        let segment = std::str::from_utf8(&raw[10..10 + name_len])
            .unwrap()
            .to_owned();
        let rest = &raw[10 + name_len..];
        let frame_len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let frame = rest[4..4 + frame_len].to_vec();
        let end = rest[4 + frame_len..].to_vec();
        assert_eq!(boundary, !end.is_empty(), "STAGE END image");
        StagedCommit {
            segment,
            at,
            frame,
            end: boundary.then_some(end),
            takes_until_commit: 1,
        }
    }
}

/// N1: a writer's creation of `segment` that lands just after a reader read
/// its HEADER short, followed by a second cut creating `successor`. Each
/// image is a whole 72-byte HEADER, written and synced.
pub(super) struct StagedCut {
    pub(super) segment: String,
    pub(super) header: Vec<u8>,
    pub(super) successor: String,
    pub(super) successor_header: Vec<u8>,
    pub(super) landed: bool,
}

impl StagedCut {
    pub(super) fn parse(raw: &[u8]) -> Self {
        let mut at = 0;
        let mut image = || {
            let name_len = raw[at] as usize;
            let name = std::str::from_utf8(&raw[at + 1..at + 1 + name_len])
                .unwrap()
                .to_owned();
            let header = raw[at + 1 + name_len..at + 73 + name_len].to_vec();
            at += 73 + name_len;
            (name, header)
        };
        let (segment, header) = image();
        let (successor, successor_header) = image();
        StagedCut {
            segment,
            header,
            successor,
            successor_header,
            landed: false,
        }
    }
}

#[derive(Default)]
pub(super) struct ForkObservation {
    pub(super) image: u8,
    pub(super) synced: bool,
    pub(super) child_returned: bool,
}

// Walk the segment's wire envelopes independently of the store reader.
pub(super) fn fork_frame_start(frames: &[u8]) -> Option<usize> {
    let mut offset = 0;
    while frames.len() - offset >= 16 {
        let frames = &frames[offset..];
        let kind = u16::from_le_bytes(frames[..2].try_into().unwrap());
        let len = u32::from_le_bytes(frames[4..8].try_into().unwrap()) as usize;
        let payload = frames.get(16..16 + len)?;
        if kind == 0x0013 {
            assert_eq!(frames[2..4], [1, 0]);
            // AP19: id 1, parent 0, version 2, name "beta", then the §13.1 watermark.
            let fields = b"\x01\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\0\x04\0beta";
            let watermark = payload.strip_prefix(fields).expect("journal FORK fields");
            // Stamps start at 1. Declaring rows stamps the catalog and collection map,
            // then the cut writes one pack-list leaf. The first put reserves its
            // AP6 interval across two levels, the collection map and the row leaf.
            let schema_pages = 2;
            let pack_list_pages = 1;
            let put_height = 2;
            let put_reservation = 6 * put_height + 2;
            let next_stamp: u64 = 1 + schema_pages + pack_list_pages + put_reservation;
            assert_eq!(
                watermark,
                next_stamp.to_le_bytes(),
                "journal FORK watermark"
            );
            return Some(offset);
        }
        offset += 16 + len;
    }
    None
}

impl Bridge {
    /// Lands the staged cut once, after the first read of its segment.
    pub(super) fn land_cut(&mut self, name: &str) {
        let Some(cut) = self.staged_cut.as_mut() else {
            return;
        };
        if cut.segment != name || cut.landed {
            return;
        }
        cut.landed = true;
        let (segment, header) = (cut.segment.clone(), cut.header.clone());
        let (successor, successor_header) = (cut.successor.clone(), cut.successor_header.clone());
        assert!(self.apply(Op::Write(&segment, &header)));
        assert!(self.apply(Op::Sync(&segment)));
        assert!(self.apply(Op::Create(&successor)));
        assert!(self.apply(Op::Write(&successor, &successor_header)));
        assert!(self.apply(Op::Sync(&successor)));
        assert!(self.apply(Op::SyncDir));
    }

    /// Lands the staged COMMIT at the first fence take on its segment. The
    /// frame overwrites the segment from the recovered end: a direct
    /// segment is padded past its frames.
    pub(super) fn land_staged(&mut self, name: &str) {
        let Some(staged) = self.staged.as_mut() else {
            return;
        };
        if staged.segment != name || staged.takes_until_commit == 0 {
            return;
        }
        staged.takes_until_commit -= 1;
        if staged.takes_until_commit != 0 {
            return;
        }
        let (at, frame, end) = (staged.at, staged.frame.clone(), staged.end.clone());
        let mut bytes = self.fs.read(name).unwrap().to_vec();
        assert!(bytes.len() >= at, "staged COMMIT starts within the segment");
        bytes.resize(bytes.len().max(at + frame.len()), 0);
        bytes[at..at + frame.len()].copy_from_slice(&frame);
        assert!(self.apply(Op::Write(name, &bytes)));
        if let Some(end) = end {
            let end_name = format!("{name}.end");
            assert!(self.apply(Op::Sync(name)));
            assert!(self.apply(Op::Write(&end_name, &end)));
            assert!(self.apply(Op::Sync(&end_name)));
        }
    }
}
