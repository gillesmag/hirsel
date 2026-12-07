use super::{HANDSHAKE, Request};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

/// Bug (8035): the proxy read the browser's request and the Place's reply
/// under a 5 s socket timeout, so an idle preconnected client, or a reply
/// that took longer, ended in "Resource temporarily unavailable (os error
/// 11)" and a cut response. Both are waits.
#[test]
fn an_idle_client_and_a_slow_reply_wait_past_the_handshake_bound() {
    let late = HANDSHAKE + Duration::from_millis(200);
    let place = TcpListener::bind("127.0.0.1:0").unwrap();
    let backend = place.local_addr().unwrap();
    let place = thread::spawn(move || {
        let (mut stream, _) = place.accept().unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        thread::sleep(late);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
    });
    let front = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = front.local_addr().unwrap();
    let browser = thread::spawn(move || {
        let mut stream = TcpStream::connect(address).unwrap();
        thread::sleep(late);
        stream
            .write_all(b"GET /app.js HTTP/1.1\r\nHost: a\r\n\r\n")
            .unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        reply
    });
    let (stream, _) = front.accept().unwrap();
    let request = Request::read(stream).unwrap().expect("the request arrives");
    assert!(
        request
            .forward(backend, &super::Current::default(), false)
            .unwrap()
            .is_none()
    );
    place.join().unwrap();
    assert_eq!(
        browser.join().unwrap(),
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
    );
}
