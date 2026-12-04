use super::*;
use hirsel_core_ir::{Body, body_frame::BodyFrame};
use std::fs::File;
use std::io;

pub(super) struct Frames {
    file: File,
    end: u64,
    rows: BTreeMap<(usize, u32), BodyFrame>,
}

impl Frames {
    pub(super) fn new(file: File) -> Self {
        Self {
            file,
            end: 0,
            rows: BTreeMap::new(),
        }
    }

    pub(super) fn seal(&mut self, unit: usize, module: &mut Module) -> io::Result<()> {
        let mut bytes = Vec::new();
        for (f, row) in module.functions.iter_mut().enumerate() {
            if let Some(body) = &mut row.body {
                self.write(unit, FuncId(f as u32), &std::mem::take(body), &mut bytes)?;
            }
        }
        Ok(())
    }

    fn write(
        &mut self,
        unit: usize,
        function: FuncId,
        body: &Body,
        bytes: &mut Vec<u8>,
    ) -> io::Result<()> {
        let frame = BodyFrame::append(&mut self.file, &mut self.end, unit, function, body, bytes)?;
        self.rows.insert((unit, function.0), frame);
        Ok(())
    }

    pub(super) fn read(&self, unit: usize, function: FuncId) -> io::Result<Option<Body>> {
        self.rows
            .get(&(unit, function.0))
            .map(|row| row.read(&self.file, unit, function, &mut Vec::new()))
            .transpose()
    }

    pub(super) fn retire(&mut self, unit: usize, function: FuncId) {
        self.rows.remove(&(unit, function.0));
    }

    pub(super) fn restore(&self, unit: usize, module: &mut Module) -> io::Result<()> {
        let mut bytes = Vec::new();
        for (index, function) in module.functions.iter_mut().enumerate() {
            if let Some(body) = &mut function.body {
                let frame = &self.rows[&(unit, index as u32)];
                *body = frame.read(&self.file, unit, FuncId(index as u32), &mut bytes)?;
            }
        }
        Ok(())
    }

    pub(super) fn revise(
        &mut self,
        unit: usize,
        function: FuncId,
        body: &mut Body,
    ) -> io::Result<()> {
        self.write(unit, function, &std::mem::take(body), &mut Vec::new())
    }
}

/// A unit's encounter slot contains its immutable body frames and mutable
/// declaration rows until callable specialization selects its live bodies.
pub(crate) struct OrderedUnits {
    modules: Vec<Cow<'static, Module>>,
    frames: Frames,
}

impl OrderedUnits {
    pub(crate) fn new(file: File, original_count: usize) -> Self {
        Self {
            modules: std::iter::repeat_with(|| Cow::Owned(Module::default()))
                .take(original_count)
                .collect(),
            frames: Frames::new(file),
        }
    }

    pub(crate) fn insert(&mut self, slot: usize, mut module: Module) -> io::Result<()> {
        self.frames.seal(slot, &mut module)?;
        self.modules[slot] = Cow::Owned(module);
        Ok(())
    }

    pub(crate) fn specialize(
        &mut self,
        reached: &[Identity],
        entry: Roots<'_>,
        limit: usize,
        input: impl FnMut(&Identity) -> Result<(FuncId, ContentHash, bool), NativeStop>,
    ) -> Result<Vec<ContentHash>, NativeStop> {
        specialize(
            &mut self.modules,
            Some(&mut self.frames),
            reached,
            entry,
            limit,
            input,
        )
    }

    pub(crate) fn join(
        self,
        entry: &Identity,
        reached: &[Identity],
    ) -> Result<(Module, FuncId), NativeStop> {
        let mut join = hirsel_core_materialize::Join::new(entry);
        let emit = |message| NativeStop::Emit {
            definition: entry.definition.clone(),
            message,
        };
        for (unit, module) in self.modules.into_iter().enumerate() {
            let mut module = module.into_owned();
            let (identity, function) = if let Some(identity) = reached.get(unit) {
                (Cow::Borrowed(identity), FuncId(0))
            } else {
                let (i, f) = module
                    .functions
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.body.is_some())
                    .expect("reached variant");
                (Cow::Owned(module.identity(f.instance)), FuncId(i as u32))
            };
            self.frames.restore(unit, &mut module)?;
            join.add(&identity, Cow::Owned(module), function)
                .map_err(emit)?;
        }
        join.finish().map_err(emit)
    }
}
