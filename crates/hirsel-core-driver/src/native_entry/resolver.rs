//! The resolver ceiling a build or a recipe grants its image.
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::release_recipe::Recipe;
use hirsel_core_net::GrantRule;
use hirsel_launch::resolver::Ceiling;

pub(crate) fn from_grants<'a>(
    rules: &[GrantRule],
    credentials: impl Iterator<Item = &'a hirsel_core_net::CredGrant>,
) -> Ceiling {
    let mut ceiling = Ceiling::default();
    for rule in rules {
        if let GrantRule::Resolve(rule) = rule {
            ceiling.resolve(rule.pattern_text());
        }
    }
    for grant in credentials {
        ceiling.credential(&grant.source().text());
    }
    ceiling
}

pub fn from_recipe(recipe: &Recipe) -> Ceiling {
    let mut ceiling = Ceiling::default();
    for grant in &recipe.launch.grants {
        match grant.kind {
            GrantKind::Net => {
                for text in &grant.values {
                    if let Ok(GrantRule::Resolve(rule)) = GrantRule::parse(text) {
                        ceiling.resolve(rule.pattern_text());
                    }
                }
            }
            GrantKind::Cred => {
                if let [source, _] = grant.values.as_slice() {
                    ceiling.credential(source);
                }
            }
            _ => {}
        }
    }
    ceiling
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_net::resolver::{self as wire, Client, Failure, Query, getaddrinfo};
    use std::{ffi::CString, net::IpAddr, process::Command};

    #[test]
    fn launch_ceiling_and_host_resolver_agree() {
        use hirsel_core_layout::Os;
        let nss = match crate::host::HOST_TARGET.os() {
            Os::Linux => true,
            Os::Macos | Os::Ios => false,
        };
        if nss && std::env::var_os("HIRSEL_TEST_NSS").is_none() {
            // Configure NSS only in the isolated test process. Other tests and
            // the host's nsswitch.conf retain their normal resolver order.
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("hosts.c");
            std::fs::write(&source, include_str!("../testdata/replay_resolver.c")).unwrap();
            let link = crate::test_fixtures::test_link();
            assert!(
                Command::new(link.driver())
                    .args(["-shared", "-fPIC"])
                    .arg(source)
                    .arg("-o")
                    .arg(dir.path().join("libnss_hirsellaw.so.2"))
                    .status()
                    .unwrap()
                    .success()
            );
            let mut paths = vec![dir.path().to_owned()];
            paths.extend(std::env::split_paths(
                &std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default(),
            ));
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "native_entry::resolver::tests::launch_ceiling_and_host_resolver_agree",
                    "--nocapture",
                ])
                .env("HIRSEL_TEST_NSS", "1")
                .env("LD_LIBRARY_PATH", std::env::join_paths(paths).unwrap())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            // Two oracle lookups, two complete Net queries, two limited ones
            // and one STS query. Refusals below never enter NSS.
            assert_eq!(
                String::from_utf8_lossy(&output.stderr)
                    .matches("resolver called\n")
                    .count(),
                7
            );
            return;
        }
        hirsel_test_platform::resolver::configure();
        let fixture = std::env::var_os("HIRSEL_TEST_NSS").is_some();
        let endpoint = if fixture { "sts.test" } else { "localhost" };
        let source =
            format!("sts:arn:aws:iam::123456789012:role/demo at:{endpoint}:443 file:/token");
        let credential = hirsel_core_net::CredGrant::new("c", &source, "mac").unwrap();
        let ceiling = from_grants(
            &[GrantRule::parse("Resolve *").unwrap()],
            [&credential].into_iter(),
        );
        let connect = || {
            let mut cmd = Command::new("child");
            let peer = ceiling.start(&mut cmd, None).unwrap();
            let token = cmd
                .get_envs()
                .find(|(key, _)| *key == wire::INSTANCE_ENV)
                .unwrap()
                .1
                .unwrap();
            (
                peer,
                hirsel_core_ids::hex::decode(token.to_str().unwrap())
                    .unwrap()
                    .try_into()
                    .unwrap(),
            )
        };
        let (peer, token) = connect();
        let client = Client::new(peer, token);
        let (other, _) = connect();
        assert_eq!(
            Client::new(other, token).lookup(Query::Net(endpoint, 2)),
            Err(Failure::Denied)
        );
        assert_eq!(
            client.lookup(Query::Sts(&wire::cred_binding("other child"))),
            Err(Failure::Denied)
        );
        let names = if fixture {
            ["DUP.TEST.", "relative"]
        } else {
            ["localhost.", "localhost"]
        };
        for name in names {
            let oracle = getaddrinfo(&CString::new(name).unwrap(), usize::MAX).unwrap();
            assert!(!oracle.is_empty());
            assert_eq!(client.lookup(Query::Net(name, 8)), Ok(oracle.clone()));
            assert_eq!(client.lookup(Query::Net(name, 1)), Ok(oracle[..1].to_vec()));
        }
        let addresses = client
            .lookup(Query::Sts(&wire::cred_binding(&source)))
            .unwrap();
        if fixture {
            let expected: [IpAddr; 2] = ["::1".parse().unwrap(), "192.0.2.17".parse().unwrap()];
            assert_eq!(addresses, expected);
            assert_eq!(client.lookup(Query::Net("no-record.test", 4)), Ok(vec![]));
        } else {
            assert_eq!(addresses, getaddrinfo(c"localhost", usize::MAX).unwrap());
        }
    }
}
