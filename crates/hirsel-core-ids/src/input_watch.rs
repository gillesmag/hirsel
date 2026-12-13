use crate::ContentHash;
use serde::{Deserialize, Serialize};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Kind {
    File,
    Source,
    Directory { exclude_tests: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stamp {
    Missing,
    Unreadable,
    Content(ContentHash),
}

#[derive(Serialize, Deserialize)]
pub struct Record {
    pub path: Vec<u8>,
    pub kind: Kind,
    pub stamp: Stamp,
    pub publishing: bool,
}

type Observer = Box<dyn FnMut(Record) -> io::Result<()> + Send>;
struct Capture {
    observe: Observer,
    error: io::Result<()>,
}
static ACTIVE: AtomicBool = AtomicBool::new(false);
static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);

pub struct Scope;

impl Scope {
    pub fn start(observer: impl FnMut(Record) -> io::Result<()> + Send + 'static) -> Self {
        let mut capture = CAPTURE.lock().unwrap();
        assert!(capture.is_none(), "one compiler request owns watch capture");
        *capture = Some(Capture {
            observe: Box::new(observer),
            error: Ok(()),
        });
        ACTIVE.store(true, Ordering::Release);
        Self
    }

    pub fn finish(self) -> io::Result<()> {
        ACTIVE.store(false, Ordering::Release);
        CAPTURE.lock().unwrap().take().unwrap().error
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
        CAPTURE.lock().unwrap().take();
    }
}

pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub fn without<T>(run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.store(self.0, Ordering::Release);
        }
    }
    let _restore = Restore(ACTIVE.swap(false, Ordering::AcqRel));
    run()
}

pub fn record(path: &Path, kind: Kind, stamp: impl FnOnce() -> Stamp) {
    send(path, kind, stamp, false);
}

pub fn publishing(path: &Path, bytes: &[u8]) {
    send(
        path,
        Kind::File,
        || Stamp::Content(ContentHash::of_bytes(bytes)),
        true,
    );
}

fn send(path: &Path, kind: Kind, stamp: impl FnOnce() -> Stamp, publishing: bool) {
    if !active() {
        return;
    }
    let record = std::path::absolute(path).map(|path| Record {
        path: path.as_os_str().as_bytes().to_owned(),
        kind,
        stamp: stamp(),
        publishing,
    });
    let mut capture = CAPTURE.lock().unwrap();
    if let Some(capture) = capture.as_mut()
        && capture.error.is_ok()
    {
        capture.error = record.and_then(&mut capture.observe);
    }
}

pub fn file(path: &Path, bytes: Option<&[u8]>) {
    record(path, Kind::File, || {
        bytes.map_or(Stamp::Missing, |bytes| {
            Stamp::Content(ContentHash::of_bytes(bytes))
        })
    });
}
