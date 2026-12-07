/// The shapes of l-body-review-1039 that a driver request expresses, as two- and
/// three-request histories.
#[rustfmt::skip]
fn review_1039_sequences() -> Vec<Seq> {
    vec![
        seq("dependency_version", vec![
        check(vec![
            core(vec![]),
            pkg("lib", &["core", "app"], vec![src("a", "lib_a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))]),
            pkg("app", &["core", "lib"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:lib.a.f()))}"###))])]),
        check(vec![
            core(vec![]),
            pkg("lib@2", &["core", "app"], vec![src("a", "lib_a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))]),
            pkg("app", &["core", "lib@2"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:lib.a.f()))}"###))])])]),
        seq("dependency_order", vec![
        check(vec![
            core(vec![]),
            pkg("lib", &["core", "app"], vec![src("a", "lib_a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))]),
            pkg("app", &["core", "lib"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:lib.a.f()))}"###))])]),
        check(vec![
            core(vec![]),
            pkg("lib", &["core", "app"], vec![src("a", "lib_a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))]),
            pkg("app", &["lib", "core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:lib.a.f()))}"###))])])]),
        seq("core_source_edit", vec![
        check(vec![
            core(vec![src("review", "core_review.hirsel", true, lit(r###"pub fn spare()->u8{1u8}"###))]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        check(vec![
            core(vec![src("review", "core_review.hirsel", true, lit(r###"pub fn spare()->u8{2u8}"###))]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])])]),
        seq("std_dependency_added", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type R:codec{x:u8}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type R:codec{x:u8}"###))])])]),
        seq("finalizer_cross_module", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub resource type R{x:u8} drop(r){}
pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(take r:a.R){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub resource type R{x:u8} drop(r){}
pub fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(take r:a.R){}"###))])])]),
        seq("codec_owner_body", vec![
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type R:codec{x:u8=1u8}
pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(x:a.R){}"###))])]),
        check(vec![
            core(vec![]),
            std_pkg(),
            pkg("app", &["core", "std"], vec![src("a", "a.hirsel", false, lit(r###"pub type R:codec{x:u8=1u8}
pub fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn use(x:a.R){}"###))])])]),
        seq("generic_cross_clone", vec![
        check(vec![
            core(vec![src("held", "core_held.hirsel", true, lit(r###"pub type P{x:u8}
pub fn make(x:u8)->P{P(x:x)}
pub fn value(p:P)->u8{p.x}"###)), src("hook", "core_hook.hirsel", true, lit(r###"clone(p:held.P){held.make(held.value(p))}"###))]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn use[T](x:T)->u8{7u8}"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:core.held.P)->core.held.P{let _=a.use(x);clone(x)}"###))])]),
        check(vec![
            core(vec![src("held", "core_held.hirsel", true, lit(r###"pub type P{x:u8}
pub fn make(x:u8)->P{P(x:x)}
pub fn value(p:P)->u8{let x=p.x; x}"###)), src("hook", "core_hook.hirsel", true, lit(r###"clone(p:held.P){held.make(held.value(p))}"###))]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn use[T](x:T)->u8{7u8}"###)), src("b", "b.hirsel", false, lit(r###"fn f(x:core.held.P)->core.held.P{let _=a.use(x);clone(x)}"###))])])]),
        seq("declaration_pass_order", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:Inline[u8]){}"###)), src("b", "b.hirsel", false, lit(r###"type R{x:Inline[u8]}"###)), src("c", "c.hirsel", false, lit(r###"pub fn g()->u8{1u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(x:Inline[u8]){}"###)), src("b", "b.hirsel", false, lit(r###"type R{x:Inline[u8]}"###)), src("c", "c.hirsel", false, lit(r###"pub fn g()->u8{2u8}"###))])])]),
        seq("global_summary_refusal", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R:plain{x:u8}
fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"fn g(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"type R:plain{x:u8}
fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"fn g(){}"###))])])]),
        seq("test_signature_reference_order", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(){b.law()}"###)), src("b", "b.hirsel", false, lit(r###"@test pub fn law(){}"###)), src("c", "c.hirsel", false, lit(r###"fn g(){}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"fn f(){b.law()}"###)), src("b", "b.hirsel", false, lit(r###"@test pub fn law(){}"###)), src("c", "c.hirsel", false, lit(r###"fn g(){let _=0u8}"###))])])]),
        seq("same_shape_refused_constant", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const X:u8=false
fn f(){}"###)), src("b", "b.hirsel", false, lit(r###"pub const Y:u8=a.X"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const X:u8=false
fn f(){let _=0u8}"###)), src("b", "b.hirsel", false, lit(r###"pub const Y:u8=a.X"###))])])]),
        seq("cycle_two_current", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f(n:u8)->u8{if n==0u8{7u8}else{b.g(n-1u8)}}"###)), src("b", "b.hirsel", false, lit(r###"pub fn g(n:u8)->u8{a.f(n)}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f(2u8)))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f(n:u8)->u8{if n==0u8{9u8}else{b.g(n-1u8)}}"###)), src("b", "b.hirsel", false, lit(r###"pub fn g(n:u8)->u8{let x=n; a.f(x)}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f(2u8)))}"###))])])]),
        seq("generic_instance_new_type", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn id[T:plain](x:T)->T{x}"###)), src("b", "b.hirsel", false, lit(r###"pub fn f()->u8{a.id(7u8)}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:b.f()))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn id[T:plain](x:T)->T{x}"###)), src("b", "b.hirsel", false, lit(r###"pub fn f()->u8{let _=a.id(3u64); a.id(7u8)}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:b.f()))}"###))])])]),
        seq("generic_refused_then_demanded", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn bad[T](x:T)->u8{x}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:7u8))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn bad[T](x:T)->u8{x}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.bad(true)))}"###))])])]),
        seq("constant_with_current_owner", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const X:u8=7u8
pub fn f()->u8{X}"###)), src("b", "b.hirsel", false, lit(r###"pub const Y:u8=a.X"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:b.Y))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub const X:u8=7u8
pub fn f()->u8{let x=X; x}"###)), src("b", "b.hirsel", false, lit(r###"pub const Y:u8=a.X"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:b.Y))}"###))])])]),
        seq("constant_parts_forward", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type R{x:u8}
pub const X:R=b.Y
pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"pub const Y:a.R=a.R(x:7u8)"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.X.x))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type R{x:u8}
pub const X:R=b.Y
pub fn f()->u8{2u8}"###)), src("b", "b.hirsel", false, lit(r###"pub const Y:a.R=a.R(x:7u8)"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.X.x))}"###))])])]),
        seq("referenced_type_current_owner", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A{x:u8}
pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"pub type B{x:a.A}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub type A{x:u8}
pub fn f()->u8{7u8}"###)), src("b", "b.hirsel", false, lit(r###"pub type B{x:a.A}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###))])])]),
        seq("decl_count_fallback", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub type R{x:u8}
pub fn f()->u8{7u8}"###))])])]),
        seq("code_identity_body", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{1u8}"###)), src("b", "b.hirsel", false, lit(r###"pub fn named[F](s:StaticFn[F],want:Bytes)->bool{code.identity(s)==want}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{let _=b.named(code.describe(a.f),code.identity(code.describe(a.f)));Error(Exit(status:a.f()))}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###)), src("b", "b.hirsel", false, lit(r###"pub fn named[F](s:StaticFn[F],want:Bytes)->bool{code.identity(s)==want}"###)), src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{let _=b.named(code.describe(a.f),code.identity(code.describe(a.f)));Error(Exit(status:a.f()))}"###))])])]),
        seq("reach_to_full", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###)), src("z", "z.hirsel", false, lit(r###"fn bad()->u8{false}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###)), src("z", "z.hirsel", false, lit(r###"fn bad()->u8{false}"###))])])]),
        seq("full_to_reach", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###)), src("z", "z.hirsel", false, lit(r###"fn bad()->u8{false}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###)), src("z", "z.hirsel", false, lit(r###"fn bad()->u8{false}"###))])])]),
        seq("entry_warning_interleave", vec![
        Req { entry: Some("app@1/a/main"), ..check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn main()->Result[(),Exit] waits{Ok(())}"###)), src("b", "b.hirsel", false, lit(r###"pub fn other()->Result[(),Exit]{Ok(())}"###))])]) },
        Req { entry: Some("app@1/b/other"), ..check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn main()->Result[(),Exit] waits{Ok(())}"###)), src("b", "b.hirsel", false, lit(r###"pub fn other()->Result[(),Exit]{Ok(())}"###))])]) },
        Req { entry: Some("app@1/a/main"), ..check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("a", "a.hirsel", false, lit(r###"pub fn main()->Result[(),Exit] waits{Ok(())}"###)), src("b", "b.hirsel", false, lit(r###"pub fn other()->Result[(),Exit]{Ok(())}"###))])]) }]),
        seq("publish_body_third", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{9u8}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{9u8}"###))])])]),
        seq("publish_refused_second", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{false}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])])]),
        Seq { fault: Fault::TornTemp, ..seq("publish_uncommitted_second", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{9u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{9u8}"###))])])]) },
        seq("publish_check_build_check", vec![
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        check(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])])]),
        seq("backend_llvm", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        Req { native: Some(llvm), ..build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]) }]),
        seq("optimization", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        Req { native: Some(optimize), ..build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]) }]),
        seq("debug_lines", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        Req { native: Some(debug_lines), ..build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]) }]),
        seq("root_limit", vec![
        build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]),
        Req { native: Some(root_limit), ..build(vec![
            core(vec![]),
            pkg("app", &["core"], vec![src("main", "main.hirsel", false, lit(r###"pub fn main()->Result[(),Exit]{Error(Exit(status:a.f()))}"###)), src("a", "a.hirsel", false, lit(r###"pub fn f()->u8{7u8}"###))])]) }]),
    ]
}

/// Sequences over the request tuple, faults, entry policy and a module ring
/// (l-body-review-1036 tuple_state.py and entry_policy.py).
fn tuple_sequences() -> Vec<Seq> {
    const MAIN0: &str = "pub fn main()->Result[(),Exit]{Ok(())}";
    const MAIN1: &str = "pub fn main()->Result[(),Exit]{Error(Exit(status:other.V))}";
    let relocated = |dir| Req {
        dir,
        ..check(app(&[
            ("a.hirsel", "a", "pub fn f()->u8{1u8}"),
            ("b.hirsel", "b", "fn g()->u8{a.f()}"),
        ]))
    };
    let edited = |v: &'static str| {
        check(app(&[
            ("a.hirsel", "a", v),
            ("b.hirsel", "b", "fn g()->u8{a.f()}"),
        ]))
    };
    let ring = |edit: bool| {
        let sources = (0..25)
            .map(|m| {
                let next = (m + 1) % 25;
                let body = if m == 0 && edit {
                    "{let _=0u8; if"
                } else {
                    "{if"
                };
                let text: &'static str = format!(
                    "pub fn f(n:u64)->u64{body} n==0u64 {{0u64}} else {{m{next}.f(n-1u64)}}}}"
                )
                .leak();
                src(
                    format!("m{m}").leak(),
                    &format!("m{m}.hirsel"),
                    false,
                    lit(text),
                )
            })
            .collect();
        check(vec![core(vec![]), pkg("app", &["core"], sources)])
    };
    // Reversing two files changes the order of declaration rows in the image.
    let ordering = |label: &str, names: [usize; 2]| {
        let texts = ["pub type A{n:u64}", "pub type B{m:u32}"];
        let sources = texts
            .iter()
            .zip(names)
            .map(|(text, name)| {
                src(
                    "ordering",
                    &format!("ordering_{label}{name}.hirsel"),
                    false,
                    lit(*text),
                )
            })
            .collect();
        Req {
            product: Product::Core,
            ..check(vec![
                core(sources),
                pkg(
                    "app",
                    &["core"],
                    vec![src("main", "main.hirsel", false, lit(MAIN0))],
                ),
            ])
        }
    };
    vec![
        // Package reuse must publish the same root as a fresh check in either order.
        seq(
            "product_order",
            vec![ordering("a", [1, 0]), ordering("b", [0, 1])],
        ),
        seq(
            "checkout_relocated",
            vec![relocated("src"), relocated("moved")],
        ),
        seq(
            "symlink_directory",
            vec![
                relocated("src"),
                Req {
                    link: Some("src"),
                    ..relocated("alias")
                },
            ],
        ),
        seq(
            "manifest_permuted",
            vec![
                check(app(&[
                    ("a.hirsel", "a", "pub fn f()->u8{1u8}"),
                    ("b.hirsel", "b", "fn g()->u8{a.f()}"),
                ])),
                check(app(&[
                    ("b.hirsel", "b", "fn g()->u8{a.f()}"),
                    ("a.hirsel", "a", "pub fn f()->u8{1u8}"),
                ])),
            ],
        ),
        seq(
            "source_moves_module",
            vec![
                check(app(&[
                    ("x.hirsel", "a", "pub fn f()->u8{1u8}"),
                    ("b.hirsel", "b", "fn g()->u8{a.f()}"),
                ])),
                check(app(&[
                    ("y.hirsel", "a", "pub fn f()->u8{1u8}"),
                    ("b.hirsel", "b", "fn g()->u8{a.f()}"),
                ])),
            ],
        ),
        seq(
            "parse_mode_changed",
            vec![
                check(vec![
                    core(vec![]),
                    pkg(
                        "app",
                        &["core"],
                        vec![src("a", "a.hirsel", false, lit("pub fn f()->u8"))],
                    ),
                ]),
                check(vec![
                    core(vec![]),
                    pkg(
                        "app",
                        &["core"],
                        vec![src("a", "a.hirsel", true, lit("pub fn f()->u8"))],
                    ),
                ]),
            ],
        ),
        seq(
            "check_to_build",
            vec![
                check(app(&[
                    ("main.hirsel", "main", MAIN1),
                    ("other.hirsel", "other", "pub const V:u8=1u8"),
                ])),
                build(app(&[
                    ("main.hirsel", "main", MAIN1),
                    ("other.hirsel", "other", "pub const V:u8=1u8"),
                ])),
            ],
        ),
        Seq {
            fault: Fault::MissingRoot,
            ..seq(
                "root_missing",
                vec![edited("pub fn f()->u8{1u8}"), edited("pub fn f()->u8{2u8}")],
            )
        },
        Seq {
            fault: Fault::TornTemp,
            ..seq(
                "unpublished_temp",
                vec![edited("pub fn f()->u8{1u8}"), edited("pub fn f()->u8{2u8}")],
            )
        },
        seq(
            "header_alternates",
            vec![
                edited("pub fn f()->u8{1u8}"),
                edited("pub fn f()->u16{1u16}"),
                edited("pub fn f()->u8{1u8}"),
            ],
        ),
        seq("ring", vec![ring(false), ring(true)]),
        // The copies of a duplicate definition share one name and one key.
        seq(
            "duplicate_copy_body",
            vec![
                check(app(&[
                    ("a.hirsel", "a", "pub fn f()->u8{1u8}"),
                    ("a#2.hirsel", "a", "pub fn f()->u8{2u8}"),
                ])),
                check(app(&[
                    ("a.hirsel", "a", "pub fn f()->u8{1u8}"),
                    ("a#2.hirsel", "a", "pub fn f()->u8{1u16}"),
                ])),
                check(app(&[
                    ("a.hirsel", "a", "pub fn f()->u8{1u16}"),
                    ("a#2.hirsel", "a", "pub fn f()->u8{1u8}"),
                ])),
            ],
        ),
    ]
}
fn sequences() -> Vec<Seq> {
    let mut seqs = review_sequences();
    seqs.extend(review_1039_sequences());
    seqs.extend(tuple_sequences());
    seqs.extend(layer_sequences());
    seqs
}

/// Steps whose check root differs from an empty store's while their answers
/// agree, with the cause.
const UNEQUAL_ROOTS: &[&str] = &[];
