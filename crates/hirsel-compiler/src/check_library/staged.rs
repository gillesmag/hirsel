//! Bounded transport from a stage producer to the check worker's HCL2 writer.
use super::wire::{PackageInput, write_wire_history, write_wire_packages};
use super::{CheckLibraryCaps, CheckedLibrary, HistoryRow, run_wire, validate_input_limits};
use crate::{Refusal, Service, supervise::InputControl, unavailable};
use hirsel_core_ids::ContentHash;
use std::io::{self, BufRead, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicBool;

pub(crate) const CHUNK_BYTES: usize = 64 << 10;
const COMPLETE: u32 = u32::MAX;

pub(crate) struct Extent {
    pub(crate) root: ContentHash,
    pub(crate) length: u64,
}

pub(crate) struct Manifest {
    pub(crate) head: Extent,
    pub(crate) closure: Vec<Extent>,
    pub(crate) history: Vec<HistoryRow>,
}

pub(crate) fn run(
    service: &Service,
    caps: CheckLibraryCaps,
    manifest: Manifest,
    socket: UnixStream,
    cancelled: &AtomicBool,
) -> Result<CheckedLibrary, Refusal> {
    validate_input_limits(
        manifest.head.length,
        manifest.closure.iter().map(|entry| entry.length),
        &manifest.history,
        caps,
    )?;
    socket.set_nonblocking(true).map_err(unavailable)?;
    run_wire(
        service,
        manifest.head.root,
        caps,
        cancelled,
        move |writer| {
            let mut source = Source {
                socket,
                control: writer.control(),
            };
            let mut block = [0; CHUNK_BYTES];
            // The helper seat, confinement and worker pipes exist before the first credit.
            source.credit()?;
            write_wire_packages(
                writer,
                manifest.head,
                manifest.closure.into_iter(),
                caps,
                |writer, extent| {
                    PackageInput {
                        root: extent.root,
                        len: extent.length,
                        source: Entry {
                            source: &mut source,
                            block: &mut block,
                            start: 0,
                            end: 0,
                            complete: false,
                        },
                    }
                    .write(writer, true)
                },
            )?;
            if source.header()? != COMPLETE || source.read(&mut [0])? != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid staged request end",
                ));
            }
            write_wire_history(writer, &manifest.history)
        },
    )
}

struct Source<'a> {
    socket: UnixStream,
    control: InputControl<'a>,
}

fn retry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

impl Source<'_> {
    fn credit(&mut self) -> io::Result<()> {
        loop {
            self.control.wait(self.socket.as_raw_fd(), libc::POLLOUT)?;
            match self.socket.write(&[1]) {
                Ok(1) => return Ok(()),
                Ok(_) => return Err(io::ErrorKind::WriteZero.into()),
                Err(error) if retry(&error) => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn header(&mut self) -> io::Result<u32> {
        let mut bytes = [0; 4];
        self.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }
}

impl Read for Source<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        loop {
            self.control.wait(self.socket.as_raw_fd(), libc::POLLIN)?;
            match self.socket.read(output) {
                Err(error) if retry(&error) => {}
                result => return result,
            }
        }
    }
}

struct Entry<'a, 'b> {
    source: &'a mut Source<'b>,
    block: &'a mut [u8; CHUNK_BYTES],
    start: usize,
    end: usize,
    complete: bool,
}

impl BufRead for Entry<'_, '_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if !self.complete && self.start == self.end {
            if self.end != 0 {
                self.source.credit()?;
            }
            let size = self.source.header()? as usize;
            if size > self.block.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid staged chunk length",
                ));
            }
            self.source.read_exact(&mut self.block[..size])?;
            self.start = 0;
            self.end = size;
            if size == 0 {
                self.source.credit()?;
                self.complete = true;
            }
        }
        Ok(&self.block[self.start..self.end])
    }

    fn consume(&mut self, amount: usize) {
        self.start += amount;
    }
}

impl Read for Entry<'_, '_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let size = self.fill_buf()?.read(output)?;
        self.consume(size);
        Ok(size)
    }
}
