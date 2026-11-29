//! Expand the already-typed numeric recipe at its source call position.
use super::*;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Site {
    pub call: CallId,
    pub next_block: u32,
    pub op: numeric_glue::NumericOp,
    pub words: Vec<(Scalar, u64)>,
}

fn fail_operand(inst: &mut Inst) -> Option<&mut Option<BlockId>> {
    match inst {
        Inst::Step { fail }
        | Inst::StackCheck { fail }
        | Inst::Unary { fail, .. }
        | Inst::Binary { fail, .. }
        | Inst::Simd { fail, .. }
        | Inst::Address { fail, .. }
        | Inst::Drop { fail, .. } => Some(fail),
        _ => None,
    }
}

pub(super) fn inline(module: &Module, body: &mut Body, sites: &[Site]) -> Result<(), &'static str> {
    let mut selected = vec![None; body.calls.len()];
    for site in sites {
        let slot = selected
            .get_mut(site.call.index())
            .ok_or("numeric recipe call index")?;
        if slot.replace(site).is_some()
            || site.next_block == 0
            || site.next_block as usize > body.blocks.len()
            || body.calls[site.call.index()]
                .fail
                .is_some_and(|f| f.index() >= body.blocks.len())
        {
            return Err("invalid numeric recipe location");
        }
    }
    for (i, call) in body.calls.iter().enumerate() {
        let marked = if let Callee::Direct(f) = call.callee {
            let key = &module.instances[module.functions[f.index()].instance.index()];
            key.definition.package_is("core", "1")
                && key.definition.0.modules == ["numeric"]
                && key.definition.0.name.starts_with('$')
        } else {
            false
        };
        if marked != selected[i].is_some() {
            return Err("missing or misplaced numeric recipe");
        }
    }
    if sites.is_empty() {
        return Ok(());
    }
    let original = body.blocks.clone();
    let terms = body.terminators.clone();
    let old = std::mem::take(&mut body.insts);
    let anchors = std::mem::take(&mut body.inst_anchors);
    let mut inserted = vec![None; body.calls.len()];
    let mut open = Vec::new();
    let mut open_anchors = Vec::new();
    for (bi, block) in original.iter().enumerate() {
        let mut current = BlockId(bi as u32);
        for i in block.insts.start as usize..(block.insts.start + block.insts.len) as usize {
            let recipe = if let Inst::Call { call } = old[i] {
                selected[call.index()]
            } else {
                None
            };
            let Some(recipe) = recipe else {
                open.push(old[i].clone());
                open_anchors.push(anchors[i]);
                continue;
            };
            if recipe.next_block as usize <= bi {
                return Err("numeric recipe continuation precedes its block");
            }
            let (args, out) = recipe.closed(module, body)?;
            let start = body.blocks.len() as u32;
            let fail = body.calls[recipe.call.index()].fail;
            let mut code = numeric_lower::Code {
                body,
                current,
                anchor: anchors[i],
                fail,
                open: &mut open,
                anchors: &mut open_anchors,
            };
            code.lower(module, recipe.op, &args, out, &recipe.words);
            current = code.current;
            if inserted[recipe.call.index()]
                .replace((start, body.blocks.len() as u32))
                .is_some()
            {
                return Err("repeated numeric call");
            }
        }
        let mut code = numeric_lower::Code {
            body,
            current,
            anchor: block.anchor,
            fail: None,
            open: &mut open,
            anchors: &mut open_anchors,
        };
        code.end(terms[bi].clone());
        body.blocks[current.index()].decision = block.decision;
    }
    if sites.iter().any(|s| inserted[s.call.index()].is_none()) {
        return Err("unreached numeric recipe instruction");
    }
    let mut first: Vec<Option<usize>> = vec![None; original.len() + 1];
    let mut last = first.clone();
    let mut next = vec![None; sites.len()];
    for (i, site) in sites.iter().enumerate() {
        if inserted[site.call.index()].is_some() {
            let b = site.next_block as usize;
            if let Some(previous) = last[b] {
                next[previous] = Some(i);
            } else {
                first[b] = Some(i);
            }
            last[b] = Some(i);
        }
    }
    let mut order = Vec::with_capacity(body.blocks.len());
    for (i, head) in first.into_iter().enumerate() {
        let mut at = head;
        while let Some(j) = at {
            let (start, end) = inserted[sites[j].call.index()].unwrap();
            order.extend(start..end);
            at = next[j];
        }
        if i < original.len() {
            order.push(i as u32);
        }
    }
    let mut remap = vec![BlockId(0); body.blocks.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old as usize] = BlockId(new as u32);
    }
    let old_blocks = std::mem::take(&mut body.blocks);
    let old_terms = std::mem::take(&mut body.terminators);
    for old in order {
        body.blocks.push(old_blocks[old as usize].clone());
        body.terminators.push(old_terms[old as usize].clone());
    }
    for edge in &mut body.edges {
        edge.target = remap[edge.target.index()];
    }
    for inst in &mut body.insts {
        if let Some(Some(b)) = fail_operand(inst) {
            *b = remap[b.index()];
        }
    }
    for call in &mut body.calls {
        call.fail = call.fail.map(|b| remap[b.index()]);
    }
    for term in &mut body.terminators {
        if let Terminator::Raise {
            cleanup: Some(b), ..
        } = term
        {
            *b = remap[b.index()];
        }
    }
    super::super::order_instructions(body);
    remap::calls(body);
    Ok(())
}

impl Site {
    fn closed(
        &self,
        module: &Module,
        body: &Body,
    ) -> Result<(Vec<ValueId>, numeric_lower::Output), &'static str> {
        use numeric_glue::NumericOp as Op;
        let call = &body.calls[self.call.index()];
        if call.fail.is_some_and(|b| b.index() >= body.blocks.len()) {
            return Err("invalid numeric failure continuation");
        }
        let Callee::Direct(f) = call.callee else {
            return Err("indirect numeric call");
        };
        let key = &module.instances[module.functions[f.index()].instance.index()];
        if self.op.marker().as_deref() != Some(key.definition.0.name.as_str()) {
            return Err("numeric recipe operation mismatch");
        }
        let sig = &module.signatures[call.signature.index()];
        let args = call.args.get(&body.pools.args).ok_or("numeric arguments")?;
        let results = call
            .results
            .get(&body.pools.values)
            .ok_or("numeric results")?;
        let (out, args, target) = match (sig.dest, sig.results.as_slice(), results, args) {
            (Some(row), [], [], [Arg::Address(to), args @ ..])
                if body
                    .addresses
                    .get(to.index())
                    .is_some_and(|a| a.ty == PlaceTy::Declared(row)) =>
            {
                let shape = module.types.get(row.index()).ok_or("numeric result row")?;
                let target = match self.op {
                    Op::TotalOrder
                        if shape.name == "core@1/core/Order"
                            && numeric_glue::variant_row(
                                shape,
                                &[("Less", 0), ("Equal", 0), ("Greater", 0)],
                            ) =>
                    {
                        None
                    }
                    Op::ToInt
                        if shape.name.starts_with("core@1/core/Result[")
                            && numeric_glue::variant_row(shape, &[("Ok", 1), ("Error", 1)])
                            && numeric_glue::error_row(module, row).is_some() =>
                    {
                        Some(
                            numeric_glue::payload(module, row, 0)
                                .ok_or("numeric Result payload")?
                                .0,
                        )
                    }
                    op if op.optional()
                        && shape.name.starts_with("core@1/core/Option[")
                        && numeric_glue::variant_row(shape, &[("None", 0), ("Some", 1)]) =>
                    {
                        Some(
                            numeric_glue::payload(module, row, 1)
                                .ok_or("numeric Option payload")?
                                .0,
                        )
                    }
                    _ => return Err("wrong numeric result row"),
                };
                (numeric_lower::Output::Place(*to, row), args, target)
            }
            (None, [Ty::Scalar(s)], [v], args)
                if body.values.get(v.index()) == Some(&Ty::Scalar(*s))
                    && !(self.op.optional() || matches!(self.op, Op::ToInt | Op::TotalOrder)) =>
            {
                (numeric_lower::Output::Value(*v), args, Some(*s))
            }
            _ => return Err("wrong numeric destination"),
        };
        if sig.params.len() != args.len() || key.arguments.len() != args.len() + 1 {
            return Err("numeric argument arity");
        }
        let mut values = Vec::with_capacity(args.len());
        let mut tags = Vec::with_capacity(args.len());
        for ((arg, param), row) in args.iter().zip(&sig.params).zip(&key.arguments) {
            let (Arg::Value(v), Param::Value(Ty::Scalar(s))) = (arg, param) else {
                return Err("non-scalar numeric operand");
            };
            let shape = module.types.get(row.index()).ok_or("numeric operand row")?;
            if !numeric_glue::scalar_row(shape, *s)
                || body.values.get(v.index()) != Some(&Ty::Scalar(*s))
            {
                return Err("wrong numeric operand row");
            }
            values.push(*v);
            tags.push(*s);
        }
        let result_row = *key.arguments.last().ok_or("missing numeric result row")?;
        let row = module
            .types
            .get(result_row.index())
            .ok_or("numeric result row")?;
        if sig.dest.map_or_else(
            || target.is_none_or(|s| !numeric_glue::scalar_row(row, s)),
            |r| r != result_row,
        ) {
            return Err("wrong numeric result row");
        }
        if !self.op.accepts(&tags, target, &self.words) {
            return Err("invalid closed numeric operands or literal words");
        }
        Ok((values, out))
    }
}
