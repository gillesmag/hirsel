use super::*;

#[test]
fn app_edge_claim_front_parity() {
    let p = Project::new();

    // 1. Private denial: public under private refused; private under public & sibling prefix admitted.
    let private_ok = r#"pub fn compose() -> app.App {
    let web = app.place("web", "services/sync")
    let api = app.place("api", "services/sync")
    app.new("edge_private", [
        app.host(web),
        app.host(api),
        http.publish(http.site("app.example", web)),
        http.private_path("app.example", "/admin", web),
        http.publish(http.site_path("app.example", "/administrator", api)),
    ])
}"#;
    p.plan(private_ok, Command::Deploy).unwrap();
    for bad_path in ["/admin", "/admin/tools"] {
        let err = p
            .plan(
                &private_ok.replace("/administrator", bad_path),
                Command::Deploy,
            )
            .unwrap_err();
        assert!(err.message.contains("conflicting destination"), "{err}");
    }
    let private_fallback = r#"pub fn compose() -> app.App {
    let web = app.place("web", "services/sync")
    app.new("edge_private_root", [
        app.host(web),
        http.private_path("app.example", "/", web),
        http.publish(http.site_path("app.example", "/docs", web)),
    ])
}"#;
    let err = p.plan(private_fallback, Command::Deploy).unwrap_err();
    assert!(err.message.contains("conflicting destination"), "{err}");

    // 2. Same-name HTTP /api + TURN refused regardless of path/case; distinct names admitted.
    let distinct_turn = r#"pub fn compose() -> app.App {
    let web = app.place("web", "services/sync")
    let relay = app.place("relay", "services/sync")
    app.new("edge_turn", [
        app.host(web),
        app.host(relay),
        http.publish(http.site_path("App.Example", "/api", web)),
        turn.publish(turn.site("relay.example", relay, 3600)),
    ])
}"#;
    p.plan(distinct_turn, Command::Deploy).unwrap();
    let err = p
        .plan(
            &distinct_turn.replace("relay.example", "app.example"),
            Command::Deploy,
        )
        .unwrap_err();
    assert!(err.message.contains("conflicting destination"), "{err}");

    // 3. Canonical host/path/trailing-slash/percent-encoding/wildcard/IP validation.
    let canonical_ok = r#"pub fn compose() -> app.App {
    let web = app.place("web", "services/sync")
    app.new("edge_canonical", [
        app.host(web),
        http.publish(http.site_path("*.example.org", "/a%2A", web)),
        http.publish(http.site_path("192.0.2.1", "/ok", web)),
    ])
}"#;
    p.plan(canonical_ok, Command::Deploy).unwrap();
    for bad_path in ["/api/", "/a%2a", "/a%41", "/a%2F", "/a/../b", "/a//b"] {
        assert!(
            p.plan(&canonical_ok.replace("/a%2A", bad_path), Command::Deploy)
                .is_err(),
            "expected refusal for path {bad_path}"
        );
    }
    for bad_host in ["bad..example", "*.192.0.2.1"] {
        assert!(
            p.plan(
                &canonical_ok.replace("*.example.org", bad_host),
                Command::Deploy,
            )
            .is_err(),
            "expected refusal for host {bad_host}"
        );
    }

    // 4. Zero-TTL and out-of-range TURN refused; 1 and u32::MAX admitted.
    for bad_ttl in ["0", "4294967296"] {
        assert!(
            p.plan(&distinct_turn.replace("3600", bad_ttl), Command::Deploy)
                .is_err(),
            "expected refusal for TURN ttl {bad_ttl}"
        );
    }
    for good_ttl in ["1", "4294967295"] {
        p.plan(&distinct_turn.replace("3600", good_ttl), Command::Deploy)
            .unwrap();
    }

    // 5. Partial member selection widening fallback over dropped path or dropped private denial refused.
    let multi_site = r#"pub fn compose() -> app.App {
    let web = app.place("web", "services/sync")
    let api = app.place("api", "services/sync")
    let guard = app.place("guard", "services/sync")
    app.new("edge_select", [
        app.host(web),
        app.host(api),
        app.host(guard),
        http.publish(http.site("app.example", web)),
        http.publish(http.site_path("app.example", "/api", api)),
        http.private_path("app.example", "/ops", guard),
    ])
}"#;
    p.write("app.hirsel", multi_site);
    let capture = p.capture(".").unwrap();
    for widened in [&["web"][..], &["web", "api"][..], &["web", "guard"][..]] {
        let err = evaluator()
            .check(&capture, &request(Command::Dev, widened))
            .unwrap_err();
        assert!(
            err.message.contains("partial site selection"),
            "{widened:?}: {err}"
        );
        assert_eq!(err.sites.len(), 2, "{widened:?}: {err}");
    }
    for safe in [&["api"][..], &["guard"][..], &["web", "api", "guard"][..]] {
        evaluator()
            .check(&capture, &request(Command::Dev, safe))
            .unwrap();
    }
}
