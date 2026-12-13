use super::{Identity, invalid, read_u64};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::Duration;

pub const MIN_FD: i32 = 32;
pub const FLAG: &str = "--hirsel-fault-disk=";

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Operation {
    Write = 1,
    Writev,
    Rename,
    DataSync,
    DirSync,
    FullSync,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FileRole {
    Root = 1,
    Journal,
    Pack,
    Manifest,
    Slot,
}

impl FileRole {
    pub fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"." => Some(Self::Root),
            b"MANIFEST.tmp" => Some(Self::Manifest),
            b"MANIFEST.a" | b"MANIFEST.b" => Some(Self::Slot),
            _ if name.strip_prefix(b"j-").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.iter().all(u8::is_ascii_digit)
            }) =>
            {
                Some(Self::Journal)
            }
            _ if name.starts_with(b"p-") => Some(Self::Pack),
            _ => None,
        }
    }
}

pub struct Site {
    pub operation: Operation,
    pub role: FileRole,
    pub identity: Identity,
    pub name: Vec<u8>,
    pub offset: i64,
    pub offered: u64,
    pub ring: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    Observe,
    Journal,
    JournalPositioned,
    Pack,
    Manifest,
    Rename,
    CutBefore,
    CutAfter,
    RingJournal,
}

impl Rule {
    fn matches(self, site: &Site) -> bool {
        use FileRole::*;
        use Operation::*;
        match self {
            Self::Observe => false,
            Self::Journal => {
                site.role == Journal
                    && (site.operation == Writev || site.operation == Write && site.offset >= 4096)
                    && !site.ring
            }
            Self::JournalPositioned => {
                site.role == Journal && site.operation == Write && site.offset >= 4096 && !site.ring
            }
            Self::Pack => site.role == Pack && matches!(site.operation, Write | Writev),
            Self::Manifest => site.role == Manifest && matches!(site.operation, Write | Writev),
            Self::Rename | Self::CutBefore | Self::CutAfter => site.operation == Rename,
            Self::RingJournal => {
                site.role == Journal && matches!(site.operation, Write | Writev) && site.ring
            }
        }
    }
}

pub struct Disk {
    socket: UnixStream,
    invocation: u64,
    rule: Rule,
    ordinal: u8,
    state: Mutex<State>,
}

struct State {
    sequence: u64,
    ordinals: [[u64; 5]; 6],
    active: bool,
    consumed: bool,
}

impl Disk {
    pub fn receive(mut socket: UnixStream, store: Identity, image: [u8; 32]) -> io::Result<Self> {
        let timeout = Some(Duration::from_secs(300));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        let mut version = [0; 4];
        socket.read_exact(&mut version)?;
        let invocation = read_u64(&socket)?;
        let mut expected_image = [0; 32];
        socket.read_exact(&mut expected_image)?;
        let expected_store = Identity {
            device: read_u64(&socket)?,
            inode: read_u64(&socket)?,
        };
        let mut options = [0; 4];
        socket.read_exact(&mut options)?;
        if version != *b"HFD1"
            || invocation == 0
            || store != expected_store
            || image != expected_image
        {
            return Err(invalid());
        }
        let (rule, active) = match options {
            [0, 0, 0, 0] => (Rule::Observe, true),
            [1, 1, 1, 0] => (Rule::Journal, false),
            [2, 1, 1, 0] => (Rule::JournalPositioned, false),
            [3, 1, 1, 0] => (Rule::Pack, false),
            [4, 1, wait @ 0..=1, 0] => (Rule::Manifest, wait == 0),
            [5, 1, 1, 0] => (Rule::Rename, false),
            [6, 1..=2, 0, 0] => (Rule::CutBefore, true),
            [7, 1..=2, 0, 0] => (Rule::CutAfter, true),
            [8, 1, 1, 0] => (Rule::RingJournal, false),
            _ => return Err(invalid()),
        };
        socket.write_all(&invocation.to_le_bytes())?;
        Ok(Self {
            socket,
            invocation,
            rule,
            ordinal: options[1],
            state: Mutex::new(State {
                sequence: 0,
                ordinals: [[0; 5]; 6],
                active,
                consumed: false,
            }),
        })
    }

    pub fn begin(&self, site: Site) -> io::Result<Event<'_>> {
        let mut state = self.state.lock().map_err(|_| invalid())?;
        let selected = self.rule.matches(&site);
        if selected && !state.active {
            state.active = self.activation()?;
        }
        let ordinal = &mut state.ordinals[site.operation as usize - 1][site.role as usize - 1];
        *ordinal = ordinal.checked_add(1).ok_or_else(invalid)?;
        let event = Event {
            disk: self,
            site,
            ordinal: *ordinal,
        };
        let action = if !selected || !state.active || state.consumed || self.rule == Rule::CutAfter
        {
            0
        } else if self.rule == Rule::CutBefore {
            if event.ordinal == u64::from(self.ordinal) {
                2
            } else {
                0
            }
        } else {
            1
        };
        state.consumed |= action != 0;
        event.send(&mut state, 1, action, 0, 0)?;
        if action == 2 {
            crash();
        }
        drop(state);
        if action == 1 {
            let mut resume = [0];
            (&self.socket).read_exact(&mut resume)?;
            if resume != [2] {
                return Err(invalid());
            }
        }
        Ok(event)
    }

    fn activation(&self) -> io::Result<bool> {
        let mut tag = 0u8;
        loop {
            // SAFETY: the connected socket and one-byte buffer are live. Only
            // a before point, serialized by state, can consume activation.
            let n = unsafe {
                libc::recv(
                    self.socket.as_raw_fd(),
                    (&raw mut tag).cast(),
                    1,
                    libc::MSG_DONTWAIT,
                )
            };
            if n == 1 && tag == 1 {
                return Ok(true);
            }
            if n >= 0 {
                return Err(invalid());
            }
            match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                error if error.kind() == io::ErrorKind::Interrupted => continue,
                error => return Err(error),
            }
        }
    }
}

pub struct Event<'a> {
    disk: &'a Disk,
    site: Site,
    ordinal: u64,
}

impl Event<'_> {
    pub fn finish(self, result: i64, errno: i32) -> io::Result<()> {
        let mut state = self.disk.state.lock().map_err(|_| invalid())?;
        let cut = self.disk.rule == Rule::CutAfter
            && self.site.operation == Operation::Rename
            && self.ordinal == u64::from(self.disk.ordinal)
            && result == 0
            && !state.consumed;
        state.consumed |= cut;
        self.send(&mut state, 2, if cut { 2 } else { 0 }, result, errno)?;
        if cut {
            crash();
        }
        Ok(())
    }

    fn send(
        &self,
        state: &mut State,
        phase: u8,
        action: u8,
        result: i64,
        errno: i32,
    ) -> io::Result<()> {
        let mut socket = &self.disk.socket;
        let site = &self.site;
        let len = u8::try_from(site.name.len()).map_err(|_| invalid())?;
        state.sequence = state.sequence.checked_add(1).ok_or_else(invalid)?;
        let mut frame = [0; 74];
        frame[..6].copy_from_slice(&[
            site.operation as u8,
            site.role as u8,
            phase,
            action,
            u8::from(site.ring),
            len,
        ]);
        let words = [
            self.disk.invocation,
            state.sequence,
            self.ordinal,
            site.identity.device,
            site.identity.inode,
            site.offset as u64,
            site.offered,
            result as u64,
        ];
        for (field, word) in frame[6..70].chunks_exact_mut(8).zip(words) {
            field.copy_from_slice(&word.to_le_bytes());
        }
        frame[70..].copy_from_slice(&errno.to_le_bytes());
        socket.write_all(&frame)?;
        socket.write_all(&site.name)
    }
}

fn crash() -> ! {
    // SAFETY: this is the armed fixture's process-crash cut.
    unsafe { libc::_exit(86) }
}

#[cfg(test)]
mod tests;
