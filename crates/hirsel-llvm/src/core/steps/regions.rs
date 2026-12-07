//! Test the window once for an acyclic effect region and pay its steps unchecked.
use super::*;

pub(crate) struct Region {
    pub(crate) header: usize,
    pub(in crate::core) nodes: BTreeSet<usize>,
    exits: BTreeSet<usize>,
    pub(in crate::core) cost: u64,
}

impl Region {
    /// Whether this plan pays ahead for steps of `block`.
    pub(crate) fn covers(&self, block: usize) -> bool {
        self.nodes.contains(&block)
    }
}

fn visit(
    body: &Body,
    block: usize,
    allowed: &[bool],
    header: usize,
    active: &mut BTreeSet<usize>,
    costs: &mut BTreeMap<usize, u64>,
) -> Option<u64> {
    if !allowed[block] {
        return Some(0);
    }
    if let Some(&cost) = costs.get(&block) {
        return Some(cost);
    }
    // Bound planner recursion as well as emitted expansion.
    if active.len() + costs.len() >= 64 || !active.insert(block) {
        return None;
    }
    let mut tail = 0;
    for next in super::next(body, block).unwrap_or_default() {
        if next != header {
            tail = tail.max(visit(body, next, allowed, header, active, costs)?);
        }
    }
    active.remove(&block);
    let own = body.blocks[block]
        .insts
        .get(&body.insts)?
        .iter()
        .filter(|i| matches!(i, Inst::Step { .. }))
        .count() as u64;
    let cost = own.checked_add(tail)?;
    costs.insert(block, cost);
    Some(cost)
}

fn plans(module: &Module, body: &Body, neutral: &[bool], checked: &BTreeSet<usize>) -> Vec<Region> {
    let flow = flow::Flow::new(body);
    // Other loop headers are boundaries. A region starting at a loop header
    // covers one trip and tests again at its back edge.
    let mut headers = BTreeSet::new();
    for b in 0..body.blocks.len() {
        for next in super::next(body, b).unwrap_or_default() {
            if flow.block_dominates(next, b) {
                headers.insert(next);
            }
        }
    }
    let mut allowed = body
        .blocks
        .iter()
        .enumerate()
        .map(|(b, row)| {
            !matches!(body.terminators[b], Terminator::Switch { .. })
                && row
                    .insts
                    .get(&body.insts)
                    .unwrap()
                    .iter()
                    .all(|i| super::region_inst(module, body, i, neutral))
        })
        .collect::<Vec<_>>();
    for &i in checked {
        allowed[i] = false;
    }
    let mut regions = Vec::new();
    for header in 0..body.blocks.len() {
        if !allowed[header] {
            continue;
        }
        let mut region_allowed = allowed.clone();
        for &h in &headers {
            if h != header {
                region_allowed[h] = false;
            }
        }
        let mut costs = BTreeMap::new();
        let Some(cost) = visit(
            body,
            header,
            &region_allowed,
            header,
            &mut BTreeSet::new(),
            &mut costs,
        ) else {
            continue;
        };
        let nodes = costs.keys().copied().collect::<BTreeSet<_>>();
        if cost < 2
            || nodes.len() < 2
            || nodes.len() > 64
            || nodes
                .iter()
                .flat_map(|&b| body.blocks[b].insts.get(&body.insts).unwrap())
                // A typed identity root emits no pointer arithmetic. Carrying
                // its memory domain must not price out an effect region.
                .filter(|inst| {
                    !matches!(inst, Inst::Address { address, .. }
                    if body.addresses[address.index()].steps.len == 0
                        && matches!(body.addresses[address.index()].base, AddressBase::Value(_))
                        && alias::writer_state_memory(module, body, *address).is_some())
                })
                .count()
                > 512
        {
            continue;
        }
        let exits = nodes
            .iter()
            .flat_map(|&b| super::next(body, b).unwrap_or_default())
            .filter(|b| *b == header || !nodes.contains(b))
            .collect();
        for &b in &nodes {
            allowed[b] = false;
        }
        regions.push(Region {
            header,
            nodes,
            exits,
            cost,
        });
    }
    regions
}
fn label(number: usize, blocks: usize, block: usize) -> Label {
    Label::new("step_region", number * blocks + block)
}
fn exit_label(number: usize, blocks: usize, block: usize) -> Label {
    Label::new("step_region_exit", number * blocks + block)
}
impl FunctionEmitter<'_> {
    pub(in crate::core) fn region_dispatch(&mut self, plan: &Region, number: usize) {
        let enough = self.step_room(&int(plan.cost));
        let n = self.counter();
        let checked = Label::new("step_region_checked", n);
        self.likely(
            &enough,
            label(number, self.body.blocks.len(), plan.header),
            checked,
        );
        self.block(checked);
    }
    pub(in crate::core) fn region_version(
        &mut self,
        plan: &Region,
        number: usize,
        location: impl Fn(Option<Anchor>) -> Option<usize>,
    ) -> Result<()> {
        self.step_labels = plan
            .nodes
            .iter()
            .map(|&b| (b, label(number, self.body.blocks.len(), b)))
            .chain(
                plan.exits
                    .iter()
                    .map(|&b| (b, exit_label(number, self.body.blocks.len(), b))),
            )
            .collect();
        self.unchecked_steps = true;
        for &b in &plan.nodes {
            self.block(label(number, self.body.blocks.len(), b));
            self.enter_block(b);
            let row = &self.body.blocks[b];
            for (offset, inst) in row.insts.get(&self.body.insts).unwrap().iter().enumerate() {
                if !matches!(inst, Inst::Const { .. }) {
                    self.debug_location =
                        location(self.body.inst_anchors[row.insts.start as usize + offset]);
                    self.inst(inst, row.insts.start as usize + offset)?;
                }
            }
            self.anchor = row.anchor;
            self.debug_location = location(row.anchor);
            self.term(b)?;
        }
        self.step_labels.clear();
        self.unchecked_steps = false;
        self.live = None;
        for &exit in &plan.exits {
            self.block(exit_label(number, self.body.blocks.len(), exit));
            self.br(Label::block(exit));
        }
        Ok(())
    }
}

pub(in crate::core) fn batch(
    module: &Module,
    body: &Body,
    neutral: &[bool],
    enabled: bool,
) -> (Vec<Region>, Vec<BTreeMap<usize, Group>>) {
    if !enabled {
        return (
            Vec::new(),
            body.blocks.iter().map(|_| BTreeMap::new()).collect(),
        );
    }
    let checked = hirsel_core_ir::residue::checked_loop_blocks(body);
    let regions = plans(module, body, neutral, &checked);
    let groups = body
        .blocks
        .iter()
        .enumerate()
        .map(|(i, block)| {
            if checked.contains(&i) {
                BTreeMap::new()
            } else {
                super::groups(module, body, neutral, block.insts)
            }
        })
        .collect();
    (regions, groups)
}
