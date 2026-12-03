use super::*;
use ring::signature::Ed25519KeyPair;
use std::os::unix::fs::PermissionsExt;
use tokio::net::TcpListener;

fn transport_key() -> tls::Identity {
    let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    tls::Identity::from_pkcs8(key.as_ref().to_vec()).unwrap()
}

fn identity() -> sign_key::Generated {
    sign_key::generate_host(SignAlg::MlDsa65).unwrap()
}

struct Endpoints {
    listener: TcpListener,
    founder: sign_key::Generated,
    workstation: sign_key::Generated,
    host: tls::Identity,
    operator: tls::Identity,
    pending: Mutex<Invitations>,
    enrolled: Mutex<Vec<[u8; 32]>>,
}

impl Endpoints {
    async fn new() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            founder: identity(),
            workstation: identity(),
            host: transport_key(),
            operator: transport_key(),
            pending: Mutex::default(),
            enrolled: Mutex::default(),
        }
    }

    fn invite(&self) -> Invitation {
        self.pending
            .lock()
            .unwrap()
            .issue(&self.founder.public)
            .unwrap()
    }

    async fn dial(&self) -> Socket {
        Socket::connect(self.listener.local_addr().unwrap())
            .await
            .unwrap()
    }

    async fn redeem(&self, invitation: &Invitation) -> io::Result<Paired> {
        client(
            &mut self.dial().await,
            invitation,
            &self.workstation,
            &self.operator,
        )
        .await
    }

    async fn accept(&self) -> io::Result<()> {
        let (socket, _) = self.listener.accept().await.unwrap();
        serve(
            socket,
            &self.pending,
            &self.founder,
            &self.host,
            async || Ok(42),
            async |key| {
                self.enrolled.lock().unwrap().push(key);
                Ok(())
            },
        )
        .await
    }
}

#[tokio::test]
async fn pairing_redeems_once_across_competing_connections_and_refuses_replay() {
    let endpoints = Endpoints::new().await;
    let invite = endpoints.invite();
    let (a, b, c, d) = tokio::join!(
        endpoints.redeem(&invite),
        endpoints.redeem(&invite),
        endpoints.accept(),
        endpoints.accept()
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert_ne!(c.is_ok(), d.is_ok());
    let paired = a.or(b).unwrap();
    assert_eq!(paired.host_key, endpoints.host.public_key);
    assert_eq!(paired.catalog, 42);
    let (client, host) = tokio::join!(endpoints.redeem(&invite), endpoints.accept());
    assert!(client.is_err() && host.is_err());
    assert_eq!(
        endpoints.enrolled.lock().unwrap().as_slice(),
        &[endpoints.operator.public_key]
    );
}

#[tokio::test]
async fn pairing_refuses_expiry_before_sending_the_founder_challenge() {
    let endpoints = Endpoints::new().await;
    let expired = endpoints
        .pending
        .lock()
        .unwrap()
        .issue_at(
            &endpoints.founder.public,
            Instant::now(),
            now_seconds().unwrap() - 120,
        )
        .unwrap();
    let attempt = async {
        let mut socket = endpoints.dial().await;
        let hello = [
            &expired.slot[..],
            &[1; 32],
            &endpoints.operator.public_key,
            &endpoints.workstation.public,
        ]
        .concat();
        write(&mut socket, &hello).await.unwrap();
        assert_eq!(read(&mut socket, 1).await.unwrap(), FAILURE);
    };
    let (_, host) = tokio::join!(attempt, endpoints.accept());
    assert!(host.is_err());
    assert!(endpoints.enrolled.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pairing_withholds_proofs_from_a_different_founder() {
    let endpoints = Endpoints::new().await;
    let invite = endpoints.invite();
    let wrong = identity();
    let challenge = async {
        let (mut socket, _) = endpoints.listener.accept().await.unwrap();
        let hello = read(&mut socket, HELLO).await.unwrap();
        let host = [
            &[5u8; 32][..],
            &endpoints.host.public_key,
            &42u128.to_le_bytes(),
        ]
        .concat();
        let message = transcript(b'H', invite.expires, &invite.founder, &hello, &host);
        write(&mut socket, &host).await.unwrap();
        write(&mut socket, &sign(&wrong, &message).unwrap())
            .await
            .unwrap();
        let ed = transcript(b'h', invite.expires, &invite.founder, &hello, &host);
        let _ = write(&mut socket, &endpoints.host.sign_pairing(&ed).unwrap()).await;
        match socket.read(&mut [0u8]).await {
            Ok(0) => (),
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => (),
            result => panic!("expected closure before any workstation proof, got {result:?}"),
        }
    };
    let (result, _) = tokio::join!(endpoints.redeem(&invite), challenge);
    assert!(result.is_err());
}

#[tokio::test]
async fn pairing_refuses_a_workstation_proof_for_a_different_endpoint() {
    let mut endpoints = Endpoints::new().await;
    let invite = endpoints.invite();
    // The secret proof is genuine. Only the signing identity differs from the advertised endpoint.
    endpoints.workstation.public = identity().public;
    let (client, host) = tokio::join!(endpoints.redeem(&invite), endpoints.accept());
    assert!(client.is_err() && host.is_err());
    assert!(endpoints.enrolled.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pairing_refuses_modified_file_fields_and_protects_the_file() {
    let endpoints = Endpoints::new().await;
    let parent = std::env::var_os("HIRSEL_OPERATOR_TEST_ROOT").unwrap_or_else(|| "/tmp".into());
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .unwrap();
    let path = dir.path().join("invite");
    for offset in [0, 8, 24, 32, 32 + mldsa65::KEY_LEN] {
        let invite = endpoints.invite();
        invite.save(&path).unwrap();
        assert!(invite.save(&path).is_err());
        let meta = path.metadata().unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o644)).unwrap();
        assert!(Invitation::open(&path).is_err());
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600)).unwrap();
        let mut bytes = invite.encode();
        bytes[offset] ^= 1;
        std::fs::write(&path, &*bytes).unwrap();
        match Invitation::open(&path) {
            Err(_) => assert_eq!(offset, 0),
            Ok((invite, _)) => {
                let (client, host) = tokio::join!(endpoints.redeem(&invite), endpoints.accept());
                assert!(client.is_err() && host.is_err());
            }
        }
        assert!(endpoints.enrolled.lock().unwrap().is_empty());
        std::fs::remove_file(&path).unwrap();
    }
}

#[tokio::test]
async fn pairing_requires_catalog_commit_and_a_distinct_signed_acknowledgment() {
    let endpoints = Endpoints::new().await;
    let invite = endpoints.invite();
    let catalog_refuses = async {
        let (socket, _) = endpoints.listener.accept().await.unwrap();
        serve(
            socket,
            &endpoints.pending,
            &endpoints.founder,
            &endpoints.host,
            async || Ok(42),
            async |_| Err(io::Error::other("enrollment refused")),
        )
        .await
    };
    let (client, host) = tokio::join!(endpoints.redeem(&invite), catalog_refuses);
    assert!(client.is_err() && host.is_err());

    let invite = endpoints.invite();
    let repeat_challenge = async {
        let (mut socket, _) = endpoints.listener.accept().await.unwrap();
        let hello = read(&mut socket, HELLO).await.unwrap();
        let host = [
            &[5u8; 32][..],
            &endpoints.host.public_key,
            &42u128.to_le_bytes(),
        ]
        .concat();
        let message = transcript(b'H', invite.expires, &invite.founder, &hello, &host);
        let challenge = sign(&endpoints.founder, &message).unwrap();
        write(&mut socket, &host).await.unwrap();
        write(&mut socket, &challenge).await.unwrap();
        let ed = transcript(b'h', invite.expires, &invite.founder, &hello, &host);
        write(&mut socket, &endpoints.host.sign_pairing(&ed).unwrap())
            .await
            .unwrap();
        read(&mut socket, 32).await.unwrap();
        read(&mut socket, mldsa65::SIG_LEN).await.unwrap();
        read(&mut socket, 64).await.unwrap();
        write(&mut socket, &challenge).await.unwrap();
    };
    let (client, _) = tokio::join!(endpoints.redeem(&invite), repeat_challenge);
    assert!(client.is_err());
}

#[tokio::test]
async fn pairing_requires_both_advertised_transport_keys_to_sign() {
    for founder in [true, false] {
        let mut endpoints = Endpoints::new().await;
        let invite = endpoints.invite();
        let advertised = transport_key().public_key;
        if founder {
            endpoints.host.public_key = advertised;
        } else {
            endpoints.operator.public_key = advertised;
        }
        let (client, host) = tokio::join!(endpoints.redeem(&invite), endpoints.accept());
        assert!(client.is_err() && host.is_err());
        assert!(endpoints.enrolled.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn consumed_file_removal_preserves_a_replacement() {
    let endpoints = Endpoints::new().await;
    let parent = std::env::var_os("HIRSEL_OPERATOR_TEST_ROOT").unwrap_or_else(|| "/tmp".into());
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .unwrap();
    let path = dir.path().join("invite");
    let first = endpoints.invite();
    first.save(&path).unwrap();
    let (_, original) = Invitation::open(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let replacement = endpoints.invite();
    replacement.save(&path).unwrap();
    remove_consumed_file(&path, original).unwrap();
    let (observed, file) = Invitation::open(&path).unwrap();
    assert_eq!(observed.slot, replacement.slot);
    remove_consumed_file(&path, file).unwrap();
    assert!(!path.exists());
}
