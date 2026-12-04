//! Request-local storage for the prepared partition bodies.

use super::*;
use hirsel_core_ir::body_frame::BodyFrame;
use std::fs::File;
use std::io;

pub(in crate::core) struct Bodies {
    file: File,
    frames: Vec<Option<BodyFrame>>,
}

impl Bodies {
    /// Seal the prepared bodies in module order after whole-unit analysis.
    /// Keep a present, empty body in each definition's row for ABI queries.
    pub(in crate::core) fn seal(module: &mut Module, file: File) -> io::Result<Self> {
        let mut writer = Writer::new(file, module.functions.len());
        for function in &mut module.functions {
            let body = function.body.as_mut().map(std::mem::take);
            writer.append(body.as_ref())?;
        }
        Ok(writer.finish())
    }

    /// Whether this directory has input for the function. Declarations and
    /// definitions in another partition carry only their row's presence.
    pub(in crate::core) fn has(&self, index: usize) -> bool {
        self.frames.get(index).is_some_and(Option::is_some)
    }

    /// The frame length and digest come from the sealed index. Read at its
    /// offset so partition workers never share a mutable file cursor.
    pub(in crate::core) fn read(&self, member: FuncId, bytes: &mut Vec<u8>) -> io::Result<Body> {
        let frame = self.frames[member.index()]
            .as_ref()
            .expect("a partition member has a body frame");
        frame.read(&self.file, 0, member, bytes)
    }
}

/// Writes definition frames in the order of the body directory.
pub(super) struct Writer {
    bodies: Bodies,
    offset: u64,
    bytes: Vec<u8>,
}

impl Writer {
    pub(super) fn new(file: File, functions: usize) -> Self {
        Self {
            bodies: Bodies {
                file,
                frames: Vec::with_capacity(functions),
            },
            offset: 0,
            bytes: Vec::new(),
        }
    }

    pub(super) fn append(&mut self, body: Option<&Body>) -> io::Result<()> {
        let frame = body
            .map(|body| {
                BodyFrame::append(
                    &mut self.bodies.file,
                    &mut self.offset,
                    0,
                    FuncId(self.bodies.frames.len() as u32),
                    body,
                    &mut self.bytes,
                )
            })
            .transpose()?;
        self.bodies.frames.push(frame);
        Ok(())
    }

    pub(super) fn finish(self) -> Bodies {
        self.bodies
    }
}
