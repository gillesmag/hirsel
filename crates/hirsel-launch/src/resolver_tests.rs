use super::*;
use hirsel_resolver::{Client, Failure, Query};

#[test]
fn broker_admits_only_dns_sts_bindings_for_this_launch() {
    let allowed = "sts:arn:role at:localhost:444 file:token";
    let refused = [
        "sts:arn:role at:LOCALHOST:444 file:token",
        "sts:arn:role at:127.0.0.1:444 file:token",
        "sts:arn:role at:localhost:444 file:another-token",
    ];
    let mut ceiling = Ceiling::default();
    ceiling.credential(allowed);
    ceiling.credential(refused[0]);
    ceiling.credential(refused[1]);
    let (stream, instance) = ceiling.channel(None).unwrap();
    let other_instance = Client::new(stream.try_clone().unwrap(), instance.map(|byte| !byte));
    let binding = wire::cred_binding(allowed);
    assert_eq!(
        other_instance.lookup(Query::Sts(&binding)),
        Err(Failure::Denied)
    );

    let client = Client::new(stream, instance);
    for source in refused {
        assert_eq!(
            client.lookup(Query::Sts(&wire::cred_binding(source))),
            Err(Failure::Denied),
            "{source}"
        );
    }
    let addresses = client.lookup(Query::Sts(&binding)).unwrap();
    assert!(addresses.iter().any(|address| address.is_loopback()));
}
