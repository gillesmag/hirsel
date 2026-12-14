use super::*;

#[test]
fn app_program_argument_binding() {
    let p = Project::new();
    let source = r#"pub fn compose() -> app.App {
        let client = app.program("client", "cli")
        let daemon = app.program("daemon", "other")
        let ep = app.program_endpoint(daemon, "rpc", app.Stream)
        app.new("demo", [
            app.entry(client),
            app.default(client),
            app.local_program(daemon),
            app.expose(ep),
            app.program_argument(client, "endpoint", ep),
        ])
    }"#;
    let dev = p.plan(source, Command::Dev).unwrap();
    assert_eq!(dev.own.foreground.as_deref(), Some("client"));
    assert_eq!(dev.own.providers, ["daemon"]);
    assert_eq!(dev.connect.bindings.len(), 1);
    assert_eq!(dev.connect.bindings[0].consumer, "client");
    assert_eq!(dev.connect.bindings[0].slot, "endpoint");
    assert_eq!(dev.connect.bindings[0].provider, "daemon");
    assert_eq!(dev.connect.bindings[0].delivery, Kind::Argument);
    assert_eq!(dev.connect.bindings[0].source, Binding::Session);

    assert!(
        p.plan(source, Command::Run)
            .unwrap_err()
            .message
            .contains("missing binding")
    );
    assert!(
        p.plan(&source.replace("app.expose(ep),", ""), Command::Dev)
            .unwrap_err()
            .message
            .contains("missing or incompatible export")
    );
    let duplicate = source.replace(
        r#"app.program_argument(client, "endpoint", ep),"#,
        r#"app.program_argument(client, "endpoint", ep), app.program_argument(client, "endpoint", ep),"#,
    );
    let conflict = p.plan(&duplicate, Command::Dev).unwrap_err();
    assert!(conflict.message.contains("conflicting destination"));
    assert_eq!(conflict.sites.len(), 2);
    assert_ne!(conflict.sites[0].start, conflict.sites[1].start);

    // Dev-only LocalProgram stays excluded from plain default build.
    let build = p.plan(source, Command::Build).unwrap();
    assert_eq!(build.selected, ["client"]);
    assert!(build.ship.input_digest.contains_key("client"));
    assert!(!build.ship.input_digest.contains_key("daemon"));
    assert!(build.release.roots.is_empty());
}

/// Bug: a local program that exports nothing and reads no input is never selected by
/// the default dev selection, so `hirsel dev` serves the entry and silently never starts
/// the background program its App declares (APP-6: local helpers enter through
/// `app.local_program`). An exported program still joins only through a consumer.
#[test]
fn app_dev_default_selection_starts_headless_local_programs() {
    let p = Project::new();
    let source = r#"pub fn compose() -> app.App {
        let client = app.program("client", "cli")
        let daemon = app.program("daemon", "other")
        app.new("demo", [app.entry(client), app.local_program(daemon)])
    }"#;
    let dev = p.plan(source, Command::Dev).unwrap();
    assert_eq!(dev.own.foreground.as_deref(), Some("client"));
    assert_eq!(dev.own.providers, ["daemon"]);
    assert!(dev.local_group("daemon").is_some());

    // An explicit selection names exactly what it starts.
    let c = p.capture(".").unwrap();
    let explicit = evaluator()
        .check(&c, &request(Command::Dev, &["client"]))
        .unwrap();
    assert!(explicit.own.providers.is_empty());

    // An exported program nobody consumes stays out; `run` never owns a background program.
    let exported = r#"pub fn compose() -> app.App {
        let client = app.program("client", "cli")
        let daemon = app.program("daemon", "other")
        let ep = app.program_endpoint(daemon, "rpc", app.Stream)
        app.new("demo", [app.entry(client), app.local_program(daemon), app.expose(ep)])
    }"#;
    assert!(
        p.plan(exported, Command::Dev)
            .unwrap()
            .own
            .providers
            .is_empty()
    );
    assert_eq!(p.plan(source, Command::Run).unwrap().selected, ["client"]);
}
