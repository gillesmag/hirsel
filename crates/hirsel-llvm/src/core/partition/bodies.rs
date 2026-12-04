//! Request-local storage for the prepared partition bodies.

use super::*;
use hirsel_core_ir::body_frame::BodyFrame;
use std::fs::File;
use std::io;

pub(super) struct Bodies {
    file: File,
    frames: Vec<Option<BodyFrame>>,
}

impl Bodies {
    /// Seal the prepared bodies in module order after whole-unit analysis.
    /// Keep a present, empty body in each definition's row for ABI queries.
    pub(super) fn seal(module: &mut Module, mut file: File) -> io::Result<Self> {
        let mut frames = Vec::with_capacity(module.functions.len());
        let mut bytes = Vec::new();
        let mut offset = 0u64;
        for (index, function) in module.functions.iter_mut().enumerate() {
            let frame = if let Some(body) = &mut function.body {
                let body = std::mem::take(body);
                Some(BodyFrame::append(
                    &mut file,
                    &mut offset,
                    0,
                    FuncId(index as u32),
                    &body,
                    &mut bytes,
                )?)
            } else {
                None
            };
            frames.push(frame);
        }
        Ok(Self { file, frames })
    }

    /// The frame length and digest come from the sealed index. Read at its
    /// offset so partition workers never share a mutable file cursor.
    pub(super) fn read(&self, member: FuncId, bytes: &mut Vec<u8>) -> io::Result<Body> {
        let frame = self.frames[member.index()]
            .as_ref()
            .expect("a partition member has a body frame");
        frame.read(&self.file, 0, member, bytes)
    }
}
