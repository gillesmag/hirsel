/// A loopback IMDSv2 server (TLS-7) that answers `rounds` credential
/// fetches with `key` as the secret access key and `token` as the session
/// token.
pub fn fake_imds(
    key: &'static [u8],
    token: Vec<u8>,
    rounds: usize,
) -> (u16, std::thread::JoinHandle<()>) {
    let json = [
        &br#"{"Code":"Success","Type":"AWS-HMAC","AccessKeyId":"ASIAEXAMPLE","SecretAccessKey":""#
            [..],
        key,
        br#"","Token":""#,
        &token,
        br#"","Expiration":"2026-01-01T00:00:00Z"}"#,
    ]
    .concat();
    imds_script(vec![ImdsRound::Credentials(json); rounds], 21600)
}

/// One credential fetch as a scripted IMDSv2 server answers it.
#[derive(Clone)]
pub enum ImdsRound {
    /// The role's credentials document.
    Credentials(Vec<u8>),
    /// This status in place of the role's credentials.
    Status(u16),
    /// The session token request is read and never answered.
    Silent,
}

/// A loopback IMDSv2 server (TLS-7) that answers one fetch per round. It
/// asserts the TTL header on each `PUT` and its session token on each `GET`.
pub fn imds_script(
    rounds: Vec<ImdsRound>,
    expected_ttl: u32,
) -> (u16, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let accept = || {
            let mut socket = super::loopback::accept_local(&listener).unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            (socket, String::from_utf8(request).unwrap())
        };
        let answer = |mut socket: std::net::TcpStream, status: u16, body: &[u8]| {
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
            socket.write_all(body).unwrap();
        };
        for round in rounds {
            let (mut socket, request) = accept();
            assert!(
                request.starts_with("PUT /latest/api/token HTTP/1.1\r\n"),
                "{request}"
            );
            assert!(request.contains(&format!(
                "\r\nX-aws-ec2-metadata-token-ttl-seconds: {expected_ttl}\r\n"
            )));
            if let ImdsRound::Silent = round {
                // Held open until the fetch gives up and closes it.
                let _ = socket.read(&mut [0]);
                continue;
            }
            answer(socket, 200, b"SESSION-1");
            let (socket, request) = accept();
            assert!(
                request.starts_with("GET /latest/meta-data/iam/security-credentials/ HTTP/1.1\r\n"),
                "{request}"
            );
            assert!(request.contains("\r\nX-aws-ec2-metadata-token: SESSION-1\r\n"));
            answer(socket, 200, b"app-role\n");
            let (socket, request) = accept();
            assert!(
                request.starts_with(
                    "GET /latest/meta-data/iam/security-credentials/app-role HTTP/1.1\r\n"
                ),
                "{request}"
            );
            assert!(request.contains("\r\nX-aws-ec2-metadata-token: SESSION-1\r\n"));
            match round {
                ImdsRound::Credentials(json) => answer(socket, 200, &json),
                ImdsRound::Status(status) => answer(socket, status, b""),
                ImdsRound::Silent => unreachable!(),
            }
        }
    });
    (port, server)
}
