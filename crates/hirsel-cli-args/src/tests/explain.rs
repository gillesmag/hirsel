use crate::{Action, ExplainOption, Invocation, parse};

#[test]
fn explain_shape_is_a_single_typed_argument() {
    let Action::Invoke(Invocation::Explain(request)) =
        parse(["explain", "OWN-7", "--shape", "view | take"].map(str::to_owned)).unwrap()
    else {
        panic!("expected an explain request");
    };
    assert_eq!(request.positional.as_deref(), Some("OWN-7"));
    assert_eq!(
        request.options,
        [ExplainOption::ExplainShape("view | take".into())]
    );
}
