use crate::decode::{Debit, DecodeResult};
use crate::ir::{Body, for_each_successor};

/// Body blocks grouped in reverse topological order, including failure edges.
pub(crate) struct BodyComponents {
    pub(crate) groups: Vec<Vec<usize>>,
    pub(crate) group_of: Vec<usize>,
}

impl BodyComponents {
    pub(crate) fn new(body: &Body, debit: &Debit<'_>) -> DecodeResult<Self> {
        let edge_debit = debit.scratch();
        let blocks = body.blocks.len();
        let mut edges = Vec::new();
        edge_debit.reserve(&mut edges, blocks)?;
        for block in 0..blocks {
            edge_debit.check()?;
            let mut successors = Vec::new();
            let mut count = 0;
            for_each_successor(body, block, |_| count += 1);
            edge_debit.reserve(&mut successors, count)?;
            for_each_successor(body, block, |next| successors.push(next.index()));
            // In reversed postorder, finish early exits before the continuation.
            successors.reverse();
            edges.push(successors);
        }
        let groups = tarjan_sccs(&edges, debit)?;
        drop(edges);
        drop(edge_debit);
        let mut group_of = Vec::new();
        debit.reserve(&mut group_of, blocks)?;
        group_of.resize(blocks, 0);
        for (index, group) in groups.iter().enumerate() {
            for &block in group {
                group_of[block] = index;
            }
        }
        Ok(Self { groups, group_of })
    }
}

/// Iterative Tarjan SCC returning components in reverse topological order.
pub(crate) fn tarjan_sccs(
    edges: &[Vec<usize>],
    debit: &Debit<'_>,
) -> DecodeResult<Vec<Vec<usize>>> {
    let mut sccs = Vec::new();
    let mut scc = Vec::new();
    walk_sccs(
        edges.len(),
        0..edges.len(),
        |i| &edges[i],
        debit,
        |node, last| {
            debit.reserve(&mut scc, 1)?;
            scc.push(node);
            if last {
                debit.reserve(&mut sccs, 1)?;
                sccs.push(std::mem::take(&mut scc));
            }
            Ok(())
        },
    )?;
    Ok(sccs)
}

/// Visit only the components reachable from the roots, in Tarjan pop order.
/// The last node of each component closes it before any of its users.
pub(crate) fn walk_sccs<'a>(
    n: usize,
    roots: std::ops::Range<usize>,
    edges: impl Fn(usize) -> &'a [usize],
    debit: &Debit<'_>,
    mut pop: impl FnMut(usize, bool) -> DecodeResult<()>,
) -> DecodeResult<()> {
    let scratch = debit.scratch();
    let mut index = Vec::new();
    let mut low = Vec::new();
    let mut on_stack = Vec::new();
    let mut stack = Vec::new();
    let mut frames: Vec<(usize, usize)> = Vec::new();
    scratch.reserve(&mut index, n)?;
    scratch.reserve(&mut low, n)?;
    scratch.reserve(&mut on_stack, n)?;
    scratch.reserve(&mut stack, n)?;
    scratch.reserve(&mut frames, n)?;
    index.resize(n, None);
    low.resize(n, 0usize);
    on_stack.resize(n, false);
    let mut next_index = 0usize;
    for root in roots {
        scratch.poll()?;
        if index[root].is_some() {
            continue;
        }
        index[root] = Some(next_index);
        low[root] = next_index;
        next_index += 1;
        on_stack[root] = true;
        stack.push(root);
        frames.push((root, 0));

        while let Some((u, edge_i)) = frames.last_mut() {
            scratch.poll()?;
            let u = *u;
            if let Some(&v) = edges(u).get(*edge_i) {
                *edge_i += 1;
                match index[v] {
                    None => {
                        index[v] = Some(next_index);
                        low[v] = next_index;
                        next_index += 1;
                        on_stack[v] = true;
                        stack.push(v);
                        frames.push((v, 0));
                    }
                    Some(v_idx) if on_stack[v] => {
                        low[u] = low[u].min(v_idx);
                    }
                    Some(_) => {}
                }
                continue;
            }
            frames.pop();
            let u_low = low[u];
            if index[u] == Some(u_low) {
                loop {
                    let w = stack.pop().unwrap();
                    on_stack[w] = false;
                    pop(w, w == u)?;
                    if w == u {
                        break;
                    }
                }
            }
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(u_low);
            }
        }
    }
    Ok(())
}
