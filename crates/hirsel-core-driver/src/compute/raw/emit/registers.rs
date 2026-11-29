//! A dispatcher return ends the lifetime of its C locals. Keep an SSA name in
//! the guest frame when it crosses a block or a possible suspension. LLVM can
//! then allocate straight-line temporaries as ordinary Wasm locals.
use super::*;

pub(super) struct Registers {
    saved: Vec<bool>,
    values: usize,
}

impl Registers {
    pub fn new(body: &Body) -> Self {
        let mut regions = vec![None; body.values.len() + body.addresses.len()];
        let mut saved = vec![false; regions.len()];
        let mut region = 0usize;
        for (bi, block) in body.blocks.iter().enumerate() {
            region += 1;
            // Incoming block arguments are written on predecessor edges or by enter().
            for p in block.params.get(&body.pools.values).unwrap() {
                saved[p.index()] = true;
            }
            let mut touch = |name: usize, here| {
                if regions[name]
                    .replace(here)
                    .is_some_and(|prior| prior != here)
                {
                    saved[name] = true;
                }
            };
            for inst in block.insts.get(&body.insts).unwrap() {
                let (uses, defs) = extent::operands(body, inst);
                for &u in &uses {
                    touch(u, region);
                }
                if matches!(inst, Inst::Drop { .. }) {
                    region += 1;
                    // The resumed finalizer continues to access its original place.
                    for u in uses {
                        touch(u, region);
                    }
                } else if let Inst::Call { call } = inst
                    && !matches!(body.calls[call.index()].callee, Callee::Runtime(_))
                {
                    region += 1;
                }
                for d in defs {
                    touch(d, region);
                }
            }
            for u in extent::terminator_uses(body, bi) {
                touch(u, region);
            }
        }
        Self {
            saved,
            values: body.values.len(),
        }
    }

    pub fn value(&self, id: ValueId) -> String {
        let owner = if self.saved[id.index()] { "f->" } else { "" };
        format!("{owner}v{}", id.0)
    }

    pub fn address(&self, id: AddressId) -> String {
        let owner = if self.saved[self.values + id.index()] {
            "f->"
        } else {
            ""
        };
        format!("{owner}a{}", id.0)
    }

    pub fn declare(&self, out: &mut String, body: &Body, saved: bool) {
        for (name, &in_frame) in self.saved.iter().enumerate() {
            if in_frame != saved {
                continue;
            }
            if let Some(ty) = body.values.get(name) {
                let ty = if matches!(ty, Ty::Vector(_)) {
                    "VectorBytes"
                } else {
                    "word"
                };
                writeln!(out, "{ty} v{name};").unwrap();
            } else {
                writeln!(out, "addr a{};", name - self.values).unwrap();
            }
        }
    }
}
