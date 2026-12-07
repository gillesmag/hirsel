/// The programs of option-l-review-1034 and l-body-review-1036, two or more requests each.
#[rustfmt::skip]
fn review_sequences() -> Vec<Seq> {
    vec![
        seq("alias_cycle_added", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub type B=u64"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub type B=a.A"###))])])]),
        seq("alias_cycle_body", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=b.B
fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"pub type B=a.A"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=b.B
fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"pub type B=a.A"###))])])]),
        seq("alias_target", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=u8"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.A)->u8{x}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=u16"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.A)->u8{x}"###))])])]),
        seq("assertion_value", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const V:u8=1u8"###)), src("b", "b.hirsel", false, lit(r###"const _:u8=a.V+254u8"###)), src("b", "b#2.hirsel", false, lit(r###"const _:u8=a.V"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const V:u8=2u8"###)), src("b", "b.hirsel", false, lit(r###"const _:u8=a.V+254u8"###)), src("b", "b#2.hirsel", false, lit(r###"const _:u8=a.V"###))])])]),
        seq("body_parse_refusal", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{let =}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])])]),
        seq("body_test_reference", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"@test fn law()->Result[(),u8]{Ok(())}
fn f(){}"###)), src("b", "b.hirsel", false, lit(r###"fn g(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"@test fn law()->Result[(),u8]{Ok(())}
fn f(){law()}"###)), src("b", "b.hirsel", false, lit(r###"fn g(){}"###))])])]),
        seq("bound_transitive", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A:key {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"pub type B {x:u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A:key {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"pub type B {x:List[u8]}"###))])])]),
        seq("clone_added", vec![
        check(vec![
            core(vec![src("held", "core_held.hirsel", false, lit(r###"pub type P { value:u64 }
pub fn make(v:u64)->P{P(value:v)}
pub fn value(p:P)->u64{p.value}"###)), src("hook_a", "core_hook_a.hirsel", false, lit(r###""###)), src("hook_b", "core_hook_b.hirsel", false, lit(r###""###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(p:held.P){let _=clone(p)}"###))])]),
        check(vec![
            core(vec![src("held", "core_held.hirsel", false, lit(r###"pub type P { value:u64 }
pub fn make(v:u64)->P{P(value:v)}
pub fn value(p:P)->u64{p.value}"###)), src("hook_a", "core_hook_a.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###)), src("hook_b", "core_hook_b.hirsel", false, lit(r###""###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(p:held.P){let _=clone(p)}"###))])])]),
        seq("clone_body", vec![
        check(vec![
            core(vec![src("deque", "core_deque.hirsel", true, repo("core/core/deque.hirsel", "", ""))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(x:Deque[u8])->Deque[u8]{clone(x)}"###))])]),
        check(vec![
            core(vec![src("deque", "core_deque.hirsel", true, repo("core/core/deque.hirsel", r###"clone[T](d: Deque[T]) {
    let count = list.len(d.ring.raw)"###, r###"clone[T](d: Deque[T]) {
    let _=0u8
    let count = list.len(d.ring.raw)"###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(x:Deque[u8])->Deque[u8]{clone(x)}"###))])])]),
        seq("clone_winner_order", vec![
        check(vec![
            core(vec![src("held", "core_held.hirsel", false, lit(r###"pub type P { value:u64 }
pub fn make(v:u64)->P{P(value:v)}
pub fn value(p:P)->u64{p.value}"###)), src("hook_a", "core_hook_a.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###)), src("hook_b", "core_hook_b.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(p:held.P){let _=clone(p)}"###))])]),
        check(vec![
            core(vec![src("hook_b", "core_hook_b.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###)), src("hook_a", "core_hook_a.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###)), src("held", "core_held.hirsel", false, lit(r###"pub type P { value:u64 }
pub fn make(v:u64)->P{P(value:v)}
pub fn value(p:P)->u64{p.value}"###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(p:held.P){let _=clone(p)}"###))])])]),
        seq("clone_winner_removed", vec![
        check(vec![
            core(vec![src("held", "core_held.hirsel", false, lit(r###"pub type P { value:u64 }
pub fn make(v:u64)->P{P(value:v)}
pub fn value(p:P)->u64{p.value}"###)), src("hook_a", "core_hook_a.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###)), src("hook_b", "core_hook_b.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(p:held.P){let _=clone(p)}"###))])]),
        check(vec![
            core(vec![src("held", "core_held.hirsel", false, lit(r###"pub type P { value:u64 }
pub fn make(v:u64)->P{P(value:v)}
pub fn value(p:P)->u64{p.value}"###)), src("hook_a", "core_hook_a.hirsel", false, lit(r###""###)), src("hook_b", "core_hook_b.hirsel", false, lit(r###"clone(p:held.P){Ok(held.make(held.value(p)))}"###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(p:held.P){let _=clone(p)}"###))])])]),
        seq("codec_context_added", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type Value:codec {x:u8}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type Value:codec {x:u8}"###))])])]),
        seq("codec_default", vec![
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type R:codec{x:u8=1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(x:a.R){}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type R:codec{x:u8=2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(x:a.R){}"###))])])]),
        seq("codec_field_changed", vec![
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type A:codec {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"pub type B:codec {x:u8}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type A:codec {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"pub type B {x:u8}"###))])])]),
        // A syntax refusal elsewhere in a's file skips its codec derive, so P has no
        // maker; the fix restores it, and b's reader must see it (stale-codec-1910).
        seq("codec_maker_parse_refusal", vec![
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type P:codec{x:u64}
fn broken(){let =}"###)), src("b", "b.hirsel", false, lit(r###"fn use(){let _c:std.codec.Codec[a.P]=std.codec.of()}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type P:codec{x:u64}
fn broken(){}"###)), src("b", "b.hirsel", false, lit(r###"fn use(){let _c:std.codec.Codec[a.P]=std.codec.of()}"###))])])]),
        // a.hirsel declares T at item 1, past the one item of a#2.hirsel, a's first file
        // in source order: the declared record binds each site in its own file
        // (stale-codec-1910).
        seq("declared_second_file", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn g(){}
pub type T{x:u8}"###)), src("a", "a#2.hirsel", false, lit(r###"fn f(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn g(){}
pub type T{x:u8}"###)), src("a", "a#2.hirsel", false, lit(r###"fn f(){}"###))])])]),
        seq("comptime_absent", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"comptime fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"comptime fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(){}"###))])])]),
        seq("constant_call_absent", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}
pub const X:u8=f()"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.X}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{2u8}
pub const X:u8=f()"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.X}"###))])])]),
        seq("constant_call_equal", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}
pub const X:u8=f()"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.X}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{0u8+1u8}
pub const X:u8=f()"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.X}"###))])])]),
        seq("constant_call_unrelated", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}
pub const X:u8=f()"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.X}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}
pub const X:u8=f()"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.X}
fn other()->u8{2u8}"###))])])]),
        constant_call_unrelated_body_sequence(),
        seq("constant_cycle", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const A:u8=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub const B:u8=1u8"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const A:u8=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub const B:u8=a.A"###))])])]),
        seq("constant_dfs_order", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"const A:u8=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub const B:u8=false"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"const A:u8=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub const B:u8=false"###))])])]),
        seq("constant_projection", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type R{x:u8}
pub const V:R=R(x:1u8)"###)), src("b", "b.hirsel", false, lit(r###"const K:u8=a.V.x"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type R{x:u16}
pub const V:R=R(x:1u16)"###)), src("b", "b.hirsel", false, lit(r###"const K:u8=a.V.x"###))])])]),
        seq("constant_ready_queue", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"const A:u8=c.C + false"###)), src("b", "b.hirsel", false, lit(r###"const B:u8=c.C + false"###)), src("c", "c.hirsel", false, lit(r###"pub const C:u8=1u8"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"const A:u8=c.C + false"###)), src("b", "b.hirsel", false, lit(r###"const B:u8=c.C + false"###)), src("c", "c.hirsel", false, lit(r###"pub const C:u8=1u8"###))])])]),
        seq("constant_value", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const V:u8=1u8"###)), src("b", "b.hirsel", false, lit(r###"fn f()->u8{a.V}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const V:u8=2u8"###)), src("b", "b.hirsel", false, lit(r###"fn f()->u8{a.V}"###))])])]),
        seq("constructor_body", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
fn f()->R{R(x:1u64)}"###)), src("b", "b.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
fn f()->R{R(x:1u64)}"###)), src("b", "b.hirsel", false, lit(r###"pub type V = R(u64)"###))])])]),
        seq("constructor_body_fixed", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
fn f()->R{R(x:1u64)}"###)), src("b", "b.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
fn f()->R{R(x:1u64)}"###)), src("b", "b.hirsel", false, lit(r###"pub type V = R(u64)"###))])])]),
        seq("constructor_const", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
const K:R=R(x:1u64)"###)), src("b", "b.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
const K:R=R(x:1u64)"###)), src("b", "b.hirsel", false, lit(r###"pub type V = R(u64)"###))])])]),
        seq("constructor_const_fixed", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
const K:R=R(x:1u64)"###)), src("b", "b.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R { x:u64 }
const K:R=R(x:1u64)"###)), src("b", "b.hirsel", false, lit(r###"pub type V = R(u64)"###))])])]),
        seq("constructor_pattern", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:u8)->u8{match x {v=>v}}"###)), src("b", "b.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:u8)->u8{match x {v=>v}}"###)), src("b", "b.hirsel", false, lit(r###"pub type V = v"###))])])]),
        seq("default_argument_absent", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f(x:u8=1u8)->u8{x}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f(x:u8=2u8)->u8{x}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])])]),
        // The anchor names a parameter, so swapping the bindings' names moves
        // the result's anchor from the first argument to the second: the reader
        // that writes its first argument under the view is refused, then not.
        seq("parameter_anchor_swapped", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type P{a:u64}
pub fn touch(mut p:P){}
pub fn pick(x:P, y:P)->View[P] in x {view x}"###)), src("b", "b.hirsel", false, lit(r###"fn use(mut q:a.P, r:a.P){let v=a.pick(q, r); a.touch(mut q); let _=v}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type P{a:u64}
pub fn touch(mut p:P){}
pub fn pick(y:P, x:P)->View[P] in x {view x}"###)), src("b", "b.hirsel", false, lit(r###"fn use(mut q:a.P, r:a.P){let v=a.pick(q, r); a.touch(mut q); let _=v}"###))])])]),
        // `bad` is the last item and gains the line break that ends it when an
        // item follows: its record is reused and its refusal still renders at
        // `false`, byte 23 of the file (line 2, column 14).
        seq("trailing_line_added", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn ok(){}
fn bad()->u8{false}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn ok(){}
fn bad()->u8{false}
fn more(){}"###))])])]),
        seq("doc_trivia", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"// doc old
pub type T{x:u8}"###)), src("b", "b.hirsel", false, lit(r###"fn bad(x:a.T)->u8{false}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"// doc new longer
pub type T{x:u8}"###)), src("b", "b.hirsel", false, lit(r###"fn bad(x:a.T)->u8{false}"###))])])]),
        seq("extension_candidate", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core", "lib"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(x:List[u8])->u64{list.len(x)}"###))]),
            pkg("lib", &["core", "app"], vec![src("list", "lib_list.hirsel", false, lit(r###"pub fn value()->u8{1u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core", "lib"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(x:List[u8])->u64{list.len(x)}"###))]),
            pkg("lib", &["core", "app"], vec![src("list", "lib_list.hirsel", false, lit(r###"pub fn len(x:List[u8])->u64{0u64}"###))])])]),
        seq("extension_new_ambiguous", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core", "lib1", "lib2"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f()->u8{list.extra()}"###))]),
            pkg("lib1", &["core", "app", "lib2"], vec![src("list", "lib1_list.hirsel", false, lit(r###"pub fn extra()->u8{1u8}"###))]),
            pkg("lib2", &["core", "app", "lib1"], vec![src("list", "lib2_list.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core", "lib1", "lib2"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f()->u8{list.extra()}"###))]),
            pkg("lib1", &["core", "app", "lib2"], vec![src("list", "lib1_list.hirsel", false, lit(r###"pub fn extra()->u8{1u8}"###))]),
            pkg("lib2", &["core", "app", "lib1"], vec![src("list", "lib2_list.hirsel", false, lit(r###"pub fn extra()->u8{2u8}"###))])])]),
        seq("failure_body", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->Result[u8,u8]{Ok(1u8)}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->Result[u8,u8]{a.f()}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->Result[u8,u8]{Error(7u8)}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->Result[u8,u8]{a.f()}"###))])])]),
        seq("finalizer_body", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub resource type R{x:u8} drop(r){}"###)), src("b", "b.hirsel", false, lit(r###"fn f(take r:a.R){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub resource type R{x:u8} drop(r){let _=0u8}"###)), src("b", "b.hirsel", false, lit(r###"fn f(take r:a.R){}"###))])])]),
        seq("foreign_duplicate_span", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(){}"###)), src("a", "a#2.hirsel", false, lit(r###"fn f(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit("// shift\nfn f(){}")), src("a", "a#2.hirsel", false, lit(r###"fn f(){}"###))])])]),
        seq("foreign_private_span", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:b.Hidden){}"###)), src("b", "b.hirsel", false, lit(r###"type Hidden{}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:b.Hidden){}"###)), src("b", "b.hirsel", false, lit("// shifted\ntype Hidden{}"))])])]),
        seq("generic_body", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn twice[T:plain](x:T)->T{x}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.twice(7u8)))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn twice[T:plain](x:T)->T{let y=x; y}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.twice(7u8)))}"###))])])]),
        seq("generic_body_result", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f[T](x:T)->u8{1u8}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f(0u8)))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f[T](x:T)->u8{7u8}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f(0u8)))}"###))])])]),
        seq("generic_transitive", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f[T](x:T)->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"pub fn f[T](x:T)->u8{a.f(x)}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:b.f(0u8)))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f[T](x:T)->u8{7u8}"###)), src("b", "b.hirsel", false, lit(r###"pub fn f[T](x:T)->u8{a.f(x)}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:b.f(0u8)))}"###))])])]),
        seq("header_type_before_function", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:Inline[u8]){}"###)), src("b", "b.hirsel", false, lit(r###"type R{x:Inline[u8]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:Inline[u8]){}"###)), src("b", "b.hirsel", false, lit(r###"type R{x:Inline[u8]}"###))])])]),
        seq("header_type_before_function_order", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:Inline[u8]){}"###)), src("b", "b.hirsel", false, lit(r###"type R{x:Inline[u8]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("b", "b.hirsel", false, lit(r###"type R{x:Inline[u8]}"###)), src("a", "a.hirsel", false, lit(r###"fn f(x:Inline[u8]){}"###))])])]),
        seq("holds_transitive", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"pub type B {x:u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"resource type B {x:u8} drop(x){}"###))])])]),
        seq("implicit_capacity", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f()->u64{let r=bound bytes 0 {1u64}; match r{Ok(x)=>x,Error(c)=>c.requested}}"###))])]),
        check(vec![
            core(vec![src("core", "core_capacity.hirsel", true, repo("core/core/core.hirsel", r###"    requested: u64,
    available: u64"###, r###"    available: u64,
    requested: u64"###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f()->u64{let r=bound bytes 0 {1u64}; match r{Ok(x)=>x,Error(c)=>c.requested}}"###))])])]),
        seq("index_builtin", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Fine {}"###)), src("b", "b.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Fine {}"###)), src("b", "b.hirsel", false, lit(r###"type u8 {}"###))])])]),
        seq("index_duplicate", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("a", "a#2.hirsel", false, lit(r###"pub fn g()->u8{2u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("a", "a#2.hirsel", false, lit(r###"pub fn f()->u8{2u8}"###))])])]),
        seq("inline_cycle", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"pub type B {x:u64}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A {x:b.B}"###)), src("b", "b.hirsel", false, lit(r###"pub type B {x:a.A}"###))])])]),
        seq("keyword_module", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(){}"###)), src("if", "if.hirsel", false, lit(r###"fn g(){}"###))])])]),
        seq("lang12_direct", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:Box[T[Box[a]]]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:Box[T[Box[a]]]}"###))])])]),
        seq("lang12_mutual_break", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t]{x:Box[b.B[Box[t]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t]{x:Box[a.A[t]]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t]{x:Box[b.B[Box[t]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t]{x:t}"###))])])]),
        seq("lang12_mutual_growth", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t]{x:Box[b.B[Box[t]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t]{x:Box[a.A[t]]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t]{x:Box[b.B[Box[t]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t]{x:Box[a.A[t]]}"###))])])]),
        seq("lang12_permutation", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t,u]{x:Box[b.B[u,t]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t,u]{x:Box[a.A[u,t]]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t,u]{x:Box[b.B[u,t]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t,u]{x:Box[a.A[u,t]]}"###))])])]),
        seq("lang12_reset", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t]{x:Box[b.B[u8]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t]{x:Box[a.A[t]]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A[t]{x:Box[b.B[u8]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type B[t]{x:Box[a.A[t]]}"###))])])]),
        seq("lang12_unused_parameter", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:b.W[T[Box[a]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type W[a]{}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:b.W[T[Box[a]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type W[a]{}"###))])])]),
        seq("lang12_wrapper_module", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:b.W[T[Box[a]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type W[a]{x:a}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:b.W[T[Box[a]]]}"###)), src("b", "b.hirsel", false, lit(r###"pub type W[a]{x:a}"###))])])]),
        seq("lang12_wrapper_own", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:W[T[Box[a]]]}
type W[a]{x:a}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type T[a]{x:W[T[Box[a]]]}
type W[a]{x:a}"###))])])]),
        seq("lang12_wrapper_package", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core", "lib"], vec![src("a", "app_a.hirsel", false, lit(r###"type T[a]{x:lib.b.W[T[Box[a]]]}"###))]),
            pkg("lib", &["core", "app"], vec![src("b", "lib_b.hirsel", false, lit(r###"pub type W[a]{x:a}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core", "lib"], vec![src("a", "app_a.hirsel", false, lit(r###"type T[a]{x:lib.b.W[T[Box[a]]]}"###))]),
            pkg("lib", &["core", "app"], vec![src("b", "lib_b.hirsel", false, lit(r###"pub type W[a]{x:a}"###))])])]),
        seq("layout_embedded", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type R {x:u8}"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.R)->u8{x.x}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type R {x:u16}"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.R)->u8{x.x}"###))])])]),
        seq("layout_failure_removed", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Good { x:u64 }"###)), src("b", "b.hirsel", false, lit(r###"type Huge { x:Inline[u64,18446744073709551615u64] }"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Good { x:u64 }"###)), src("b", "b.hirsel", false, lit(r###""###))])])]),
        seq("layout_first_failure_order", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Huge {x:Inline[u64,18446744073709551615u64]}"###)), src("b", "b.hirsel", false, lit(r###"type Other {x:Inline[u64,18446744073709551615u64]}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("b", "b.hirsel", false, lit(r###"type Other {x:Inline[u64,18446744073709551615u64]}"###)), src("a", "a.hirsel", false, lit(r###"type Huge {x:Inline[u64,18446744073709551615u64]}"###))])])]),
        seq("layout_global_failure", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Good { x:u64 }"###)), src("b", "b.hirsel", false, lit(r###""###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Good { x:u64 }"###)), src("b", "b.hirsel", false, lit(r###"type Huge { x:Inline[u64,18446744073709551615u64] }"###))])])]),
        seq("macro_absent", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"macro f() {1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"macro f() {2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(){}"###))])])]),
        seq("module_split", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub type B=a.A"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=b.B"###)), src("b", "b.hirsel", false, lit(r###"pub type B=u8"###))])])]),
        seq("native_const", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:other.V))}"###)), src("other", "other.hirsel", false, lit(r###"pub const V:u8=1u8"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:other.V))}"###)), src("other", "other.hirsel", false, lit(r###"pub const V:u8=7u8"###))])])]),
        seq("native_foreign_body", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:other.value()))}"###)), src("other", "other.hirsel", false, lit(r###"pub fn value()->u8{1u8}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:other.value()))}"###)), src("other", "other.hirsel", false, lit(r###"pub fn value()->u8{7u8}"###))])])]),
        seq("native_reorder", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:other.value()))}"###)), src("other", "other.hirsel", false, lit(r###"pub fn value()->u8{7u8}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("other", "other.hirsel", false, lit(r###"pub fn value()->u8{7u8}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:other.value()))}"###))])])]),
        seq("negative_module_head", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f()->u8{other.value()}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f()->u8{other.value()}"###)), src("other", "other.hirsel", false, lit(r###"pub fn value()->u8{1u8}"###))])])]),
        seq("new_body_refusal", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{false}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])])]),
        seq("opaque_private_field", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub opaque type R{x:u8}"###)), src("b", "b.hirsel", false, lit(r###"type Boxed{x:a.R}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub opaque type R{x:u64}"###)), src("b", "b.hirsel", false, lit(r###"type Boxed{x:a.R}"###))])])]),
        seq("prelude_negative_type", vec![
        check(vec![
            core(vec![src("core", "core_core.hirsel", false, repo("core/core/core.hirsel", "", ""))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(x:Absent){}"###))])]),
        check(vec![
            core(vec![src("core", "core_core.hirsel", false, repo("core/core/core.hirsel", "", r###"
pub type Absent {}"###))]),
            pkg("app", &["core"], vec![src("a", "app_a.hirsel", false, lit(r###"fn f(x:Absent){}"###))])])]),
        seq("private_alias", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Hidden=u8
pub type Public=Hidden"###)), src("b", "b.hirsel", false, lit(r###"fn use(x:a.Public)->u8{x}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type Hidden=u16
pub type Public=Hidden"###)), src("b", "b.hirsel", false, lit(r###"fn use(x:a.Public)->u8{x}"###))])])]),
        seq("private_function_body", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn hidden()->u8{1u8}
pub fn value()->u8{hidden()}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.value()))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn hidden()->u8{7u8}
pub fn value()->u8{hidden()}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.value()))}"###))])])]),
        seq("reexport_alias", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=u8"###)), src("b", "b.hirsel", false, lit(r###"pub type B=a.A"###)), src("c", "c.hirsel", false, lit(r###"fn f(x:b.B)->u8{x}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A=u16"###)), src("b", "b.hirsel", false, lit(r###"pub type B=a.A"###)), src("c", "c.hirsel", false, lit(r###"fn f(x:b.B)->u8{x}"###))])])]),
        seq("repair_one_body_refusal", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn bad()->u8{false}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn bad()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###))])])]),
        seq("same_module_file_tie", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a#z.hirsel", false, lit(r###"pub fn f(x:Inline[u8]){}"###)), src("a", "a#a.hirsel", false, lit(r###"pub fn f(x:Inline[u16]){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a#a.hirsel", false, lit(r###"pub fn f(x:Inline[u8]){}"###)), src("a", "a#z.hirsel", false, lit(r###"pub fn f(x:Inline[u16]){}"###))])])]),
        seq("symbol_body_insertion", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn a()->u8{1u8}
fn b(x:u8)->u8{x}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn a()->u8{let z=1u8;z}
fn b(x:u8)->u8{x}"###))])])]),
        seq("test_added", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn law()->Result[(),u8]{Ok(())}"###)), src("b", "b.hirsel", false, lit(r###"fn g(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"@test fn law()->Result[(),u8]{Ok(())}"###)), src("b", "b.hirsel", false, lit(r###"fn g(){}"###))])])]),
        seq("test_body_added", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"@test fn law(){}
fn f(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"@test fn law(){}
fn f(){law()}"###))])])]),
        seq("test_header_flip", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"const K:u8=b.law()"###)), src("b", "b.hirsel", false, lit(r###"pub fn law()->u8{1u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"const K:u8=b.law()"###)), src("b", "b.hirsel", false, lit(r###"@test pub fn law()->u8{1u8}"###))])])]),
        seq("test_signature_before_reference_order", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(){b.law()}"###)), src("b", "b.hirsel", false, lit(r###"@test pub fn law(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(){b.law()}"###)), src("b", "b.hirsel", false, lit(r###"@test pub fn law(){}"###))])])]),
        seq("two_body_refusals_order", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn bad()->u8{false}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn bad()->u8{true}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###))])])]),
        seq("unchanged_body_refusal", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###))])])]),
        seq("unreachable_body_refusal", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn bad()->u8{false}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###))])])]),
        seq("via_conversion_body", vec![
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub opaque type Email: codec via String(to: text, from: parse) {
    text: String
}

fn text(e: Email) -> View[String] in e {
    view e.text
}

fn parse(take s: String) -> Result[Email, String] {
    match string.next_scalar(s, 0) {
        Some(_) => Ok(Email(text: s)),
        None => Error(s)
    }
}

"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.Email){}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub opaque type Email: codec via String(to: text, from: parse) {
    text: String
}

fn text(e: Email) -> View[String] in e {
    view e.text
}

fn parse(take s: String) -> Result[Email, String] {
    let _=0u8
    match string.next_scalar(s, 0) {
        Some(_) => Ok(Email(text: s)),
        None => Error(s)
    }
}

"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.Email){}"###))])])]),
        seq("via_representation", vec![
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub opaque type Email: codec via String(to: text, from: parse) {
    text: String
}

fn text(e: Email) -> View[String] in e {
    view e.text
}

fn parse(take s: String) -> Result[Email, String] {
    match string.next_scalar(s, 0) {
        Some(_) => Ok(Email(text: s)),
        None => Error(s)
    }
}

"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.Email){}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub opaque type Email: codec via u64(to: text, from: parse) {
    text: String
}

fn text(e: Email) -> View[String] in e {
    view e.text
}

fn parse(take s: String) -> Result[Email, String] {
    match string.next_scalar(s, 0) {
        Some(_) => Ok(Email(text: s)),
        None => Error(s)
    }
}

"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:a.Email){}"###))])])]),
        seq("waits_body", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8 waits{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8 waits{a.f()}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8 waits{2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8 waits{a.f()}"###))])])]),
        seq("waits_header", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8 waits{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use()->u8{a.f()}"###))])])]),
    ]
}
