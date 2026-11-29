use serde_json::{Value, json};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

pub(super) struct Client {
    child: Child,
    input: Option<BufWriter<ChildStdin>>,
    output: BufReader<ChildStdout>,
}

impl Client {
    pub(super) fn spawn(command: &mut Command) -> (Self, Option<ChildStderr>) {
        let mut child = command
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = BufWriter::new(child.stdin.take().unwrap());
        let output = BufReader::new(child.stdout.take().unwrap());
        let stderr = child.stderr.take();
        (
            Self {
                child,
                input: Some(input),
                output,
            },
            stderr,
        )
    }

    pub(super) fn send(&mut self, message: &Value) {
        let body = serde_json::to_vec(message).unwrap();
        let input = self.input.as_mut().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        input.write_all(&body).unwrap();
        input.flush().unwrap();
    }

    pub(super) fn receive(&mut self) -> Value {
        let mut header = String::new();
        if self.output.read_line(&mut header).unwrap() == 0 {
            panic!("server closed stdout: {:?}", self.child.wait().unwrap());
        }
        let length = header
            .strip_prefix("Content-Length: ")
            .unwrap_or_else(|| panic!("unexpected stdout: {header}"))
            .strip_suffix("\r\n")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        header.clear();
        self.output.read_line(&mut header).unwrap();
        assert_eq!(header, "\r\n");
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    pub(super) fn request(&mut self, id: u64, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }

    pub(super) fn response(&mut self, id: u64) -> Value {
        loop {
            let message = self.receive();
            if message["id"] == id {
                return message;
            }
            assert_eq!(
                message["method"], "textDocument/publishDiagnostics",
                "{message}"
            );
        }
    }

    pub(super) fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc":"2.0", "method":method, "params":params}));
    }

    pub(super) fn open_uri(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {
                "uri": uri, "languageId": "hirsel", "version": 1, "text": text
            }}),
        );
    }

    pub(super) fn change_uri(&mut self, uri: &str, version: i64, changes: Value) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": version},
                "contentChanges": changes
            }),
        );
    }

    pub(super) fn shutdown(mut self, id: u64) {
        self.request(id, "shutdown", Value::Null);
        assert_eq!(self.response(id)["result"], Value::Null);
        self.notify("exit", Value::Null);
        self.finish();
    }

    pub(super) fn finish(mut self) {
        drop(self.input.take());
        assert!(self.output.fill_buf().unwrap().is_empty());
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
