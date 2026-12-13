use super::Applied;
use crate::*;

pub fn report(module: &Module, applied: &Applied) -> String {
    let name = |f: FuncId| {
        module.instances[module.functions[f.index()].instance.index()]
            .definition
            .to_string()
    };
    let mut s = format!(
        "returnable: {} represented, {} refused, {} roots, {} stackful roots\n",
        applied.represented.len(),
        applied.refused.len(),
        applied.roots,
        applied.stackful_roots
    );
    for &f in &applied.represented {
        s.push_str(&format!("  represented f{} {}\n", f.0, name(f)));
    }
    for &(f, r) in &applied.refused {
        s.push_str(&format!("  refused f{} {} {r:?}\n", f.0, name(f)));
    }
    for &(e, c, why) in &applied.stackful {
        s.push_str(&format!(
            "  stackful root f{} {} -> f{} {} {why:?}\n",
            e.0,
            name(e),
            c.0,
            name(c)
        ));
    }
    for (f, z) in &applied.transfers {
        s.push_str(&format!(
            "  transfer root f{} {}: area {} = word 8 + child {} + slots {} of {} + dest {} + demoted {}; job dead {}\n",
            f.0,
            name(*f),
            z.area,
            z.child,
            z.slots,
            z.all_slots,
            z.dest,
            z.demoted,
            z.job_dead
        ));
    }
    for (f, z) in &applied.sizes {
        s.push_str(&format!(
            "  area f{} {}: {} = word 8 + child {} + slots {} of {} + dest {} + demoted {}; receives {} returnable, {} stackful\n",
            f.0,
            name(*f),
            z.area,
            z.child,
            z.slots,
            z.all_slots,
            z.dest,
            z.demoted,
            z.receives,
            z.stackful_receives
        ));
    }
    s
}
