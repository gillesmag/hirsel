/// Iterative Tarjan SCC returning components in callee-first (dependency-first) order.
pub(super) fn tarjan_sccs(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = edges.len();
    let mut index = vec![None::<usize>; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut next_index = 0usize;
    let mut sccs = Vec::new();

    for root in 0..n {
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
            let u = *u;
            if let Some(&v) = edges[u].get(*edge_i) {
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
                let mut scc = Vec::new();
                loop {
                    let w = stack.pop().unwrap();
                    on_stack[w] = false;
                    scc.push(w);
                    if w == u {
                        break;
                    }
                }
                sccs.push(scc);
            }
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(u_low);
            }
        }
    }
    sccs
}
