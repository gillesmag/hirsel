//! Live-budget row interning for multi-body normal-form decoding.
use super::*;

/// Interns decoded layout `Row`s across multiple bodies under a live `Debit`.
/// Deduplicated rows drop their per-row decode debit immediately, refunding the
/// duplicate allocation back to the shared `DecodeBudget`.
pub struct RowPool<'b> {
    rows: std::collections::HashSet<hirsel_core_layout::Row>,
    debit: Debit<'b>,
}

impl<'b> RowPool<'b> {
    pub fn new(budget: &Debit<'b>) -> Self {
        Self {
            rows: std::collections::HashSet::new(),
            debit: budget.scratch(),
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn held_bytes(&self) -> usize {
        self.debit.held_bytes()
    }

    pub(super) fn intern(
        &mut self,
        row: hirsel_core_layout::Row,
        row_debit: Debit<'b>,
    ) -> DecodeResult<hirsel_core_layout::Row> {
        if let Some(shared) = self.rows.get(&row) {
            let shared = std::sync::Arc::clone(shared);
            drop((row, row_debit));
            return Ok(shared);
        }
        self.debit
            .charge_bytes(std::mem::size_of::<(hirsel_core_layout::Row, u8)>().saturating_mul(4))?;
        self.debit.absorb(row_debit);
        self.rows.insert(std::sync::Arc::clone(&row));
        Ok(row)
    }
}

pub fn decode_with_rows<'b>(
    bytes: &[u8],
    budget: &Debit<'b>,
    rows: &mut RowPool<'b>,
) -> DecodeResult<DecodedBody> {
    super::decode_impl(bytes, budget, Some(rows))
}

pub(super) fn read_types<'a, 'b, 'c>(
    input: &mut Read<'a, 'c>,
    budget: &Debit<'b>,
    rows: Option<&mut RowPool<'b>>,
) -> DecodeResult<Vec<hirsel_core_layout::Row>> {
    let Some(pool) = rows else {
        return Wire::read(input);
    };
    let len = input.count()?;
    input.nested(|input| {
        let mut types = Vec::new();
        for _ in 0..len {
            let row_debit = budget.scratch();
            let row = input.with_budget(&row_debit, Wire::read)?;
            let shared = pool.intern(row, row_debit)?;
            input.budget.reserve(&mut types, 1)?;
            types.push(shared);
        }
        Ok(types)
    })
}

pub(super) fn decode_payload<'b>(
    bytes: &[u8],
    budget: &Debit<'b>,
    rows: Option<&mut RowPool<'b>>,
) -> DecodeResult<(Module, Vec<Vec<ContentHash>>)> {
    let mut input = Read::new(bytes, BODY_MAGIC, budget)?;
    let types = read_types(&mut input, budget, rows)?;
    let signatures = Wire::read(&mut input)?;
    let pointees = Wire::read(&mut input)?;
    let static_count = input.count()?;
    let statics = input.read_vec(static_count, Read::static_data)?;
    let instances = Wire::read(&mut input)?;
    let len = input.count()?;
    let functions = input.read_vec(len, read_function)?;
    let module = Module {
        types,
        signatures,
        pointees,
        statics,
        instances,
        functions,
        ..Module::default()
    };
    input.check_globals(&module)?;
    let closures = std::mem::take(&mut input.instance_closures);
    input.end()?;
    Ok((module, closures))
}

pub(super) fn read_function(input: &mut Read<'_, '_>) -> DecodeResult<Function> {
    let instance = Wire::read(input)?;
    let signature = Wire::read(input)?;
    let flags = u8::read(input)?;
    if flags > 7 {
        return Err(wire::invalid("invalid function flags"));
    }
    let body = bool::read(input)?.then(|| read_body(input)).transpose()?;
    Ok(Function {
        instance,
        signature,
        versioned: flags & 1 != 0,
        cold: flags & 2 != 0,
        pack_export: flags & 4 != 0,
        body,
    })
}

fn read_body(input: &mut Read<'_, '_>) -> DecodeResult<Body> {
    let mut body = Body::default();
    for _ in 0..input.count()? {
        let params = Wire::read(input)?;
        let len = input.count()?;
        let start = body.insts.len();
        input.nested(|input| {
            for _ in 0..len {
                let inst = Inst::read(input)?;
                input.budget.reserve(&mut body.insts, 1)?;
                body.insts.push(inst);
            }
            Ok(())
        })?;
        let insts = PoolRange::new(start as u32, len as u32);
        input.budget.reserve(&mut body.blocks, 1)?;
        input.budget.reserve(&mut body.terminators, 1)?;
        body.blocks.push(Block {
            params,
            insts,
            anchor: None,
            decision: false,
        });
        body.terminators.push(Wire::read(input)?);
    }
    input
        .budget
        .reserve(&mut body.inst_anchors, body.insts.len())?;
    body.inst_anchors.resize(body.insts.len(), None);
    body.compact_roots = Wire::read(input)?;
    body.values = Wire::read(input)?;
    body.slots = Wire::read(input)?;
    body.addresses = Wire::read(input)?;
    body.calls = Wire::read(input)?;
    body.edges = Wire::read(input)?;
    input.check_locals(&body)?;
    body.pools = std::mem::take(&mut input.pools);
    Ok(body)
}
