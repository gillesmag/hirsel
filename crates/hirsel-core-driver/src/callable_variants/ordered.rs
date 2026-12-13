use super::*;
use hirsel_core_ir::{Body, body_frame::BodyFrame};
use std::fs::File;
use std::io;

pub(crate) fn preparation_width() -> usize {
    let spare = hirsel_guard::limit()
        .zip(hirsel_guard::data_used())
        .map_or(0, |(limit, used)| limit.saturating_sub(used));
    // Keep room for the joined module and the per-worker type and ABI caches.
    hirsel_guard::jobs().min((spare / (192 << 20)).clamp(1, 6) as usize)
}

/// About a MiB of input per worker. Oversized units and single-worker
/// builds keep the streaming path's one-unit working set.
pub(crate) fn batch<T>(
    input: &mut std::iter::Peekable<impl Iterator<Item = T>>,
    width: usize,
    size: impl Fn(&T) -> u64,
) -> Vec<Vec<T>> {
    let mut groups = Vec::new();
    let mut left = 0u64;
    while let Some(item) = input.peek() {
        let bytes = size(item);
        if bytes > 1 << 20 && !groups.is_empty() {
            break;
        }
        if left == 0 {
            if groups.len() == width {
                break;
            }
            groups.push(Vec::new());
            left = 1 << 20;
        }
        let group = groups.last_mut().unwrap();
        group.push(input.next().unwrap());
        left = left.saturating_sub(bytes);
        if width == 1 || bytes > 1 << 20 {
            break;
        }
        if group.len() == 64 {
            left = 0;
        }
    }
    groups
}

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
    sizes: Vec<u64>,
    identities: Vec<Vec<Identity>>,
}

impl OrderedUnits {
    pub(crate) fn new(file: File, original_count: usize) -> Self {
        Self {
            modules: std::iter::repeat_with(|| Cow::Owned(Module::default()))
                .take(original_count)
                .collect(),
            frames: Frames::new(file),
            sizes: vec![0; original_count],
            identities: Vec::new(),
        }
    }

    pub(crate) fn insert(&mut self, slot: usize, mut module: Module) -> io::Result<()> {
        let before = self.frames.end;
        self.frames.seal(slot, &mut module)?;
        self.sizes[slot] = self.frames.end - before;
        self.modules[slot] = Cow::Owned(module);
        Ok(())
    }

    pub(crate) fn insert_bound(
        &mut self,
        slot: usize,
        module: Module,
        identities: Vec<Identity>,
    ) -> io::Result<()> {
        self.insert(slot, module)?;
        if self.identities.is_empty() {
            self.identities.resize_with(self.modules.len(), Vec::new);
        }
        self.identities[slot] = identities;
        Ok(())
    }

    pub(crate) fn specialize(
        &mut self,
        reached: &[Identity],
        entry: Roots<'_>,
        limit: crate::InstanceLimit,
        input: impl FnMut(&Identity) -> Result<(FuncId, ContentHash, bool), NativeStop>,
    ) -> Result<Vec<ContentHash>, NativeStop> {
        specialize(
            &mut self.modules,
            Some(&mut self.frames),
            &std::mem::take(&mut self.identities),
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
        self.join_with_width(entry, reached, 1)
    }

    pub(crate) fn join_with_width(
        self,
        entry: &Identity,
        reached: &[Identity],
        width: usize,
    ) -> Result<(Module, FuncId), NativeStop> {
        let mut join = hirsel_core_materialize::Join::new(entry);
        let emit = |message| NativeStop::Emit {
            definition: entry.definition.clone(),
            message,
        };
        let mut modules = self.modules.into_iter().enumerate().peekable();
        if width > 1 {
            // ABI and symbol hashes depend only on this unit. Table resolution
            // and conflicts still follow encounter order, including variants.
            let mut caches: Vec<_> = (0..width)
                .map(|_| hirsel_core_ir::normal::AbiClosureCache::default())
                .collect();
            let mut originals = modules.by_ref().take(reached.len()).peekable();
            while originals.peek().is_some() {
                let groups = batch(&mut originals, width, |(unit, _)| self.sizes[*unit]);
                let tasks = groups.into_iter().zip(&mut caches).collect();
                let prepared = hirsel_guard::in_order(tasks, |(group, cache)| {
                    Ok::<_, io::Error>(
                        group
                            .into_iter()
                            .map(|(unit, module)| {
                                let mut module = module.into_owned();
                                self.frames.restore(unit, &mut module)?;
                                Ok::<_, io::Error>(hirsel_core_materialize::PreparedUnit::new(
                                    &reached[unit],
                                    Cow::Owned(module),
                                    FuncId(0),
                                    cache,
                                ))
                            })
                            .collect::<Vec<_>>(),
                    )
                })?;
                for unit in prepared.into_iter().flatten() {
                    join.add_prepared(unit?).map_err(emit)?;
                }
            }
        }
        for (unit, module) in modules {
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
