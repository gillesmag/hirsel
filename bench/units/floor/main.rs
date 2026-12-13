//! Linux, one TCP stream, fixed 64-byte echoes. Pin externally with taskset.
mod generator;
mod trace;
mod uring;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use trace as probe;

struct Meter;

// SAFETY: all allocations and frees use System with the supplied layout.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        probe::allocated();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Meter = Meter;

const SIZE: usize = 64;
const WARM: usize = 1000;

struct Echo {
    stream: TcpStream,
    frame: [u8; SIZE],
    used: usize,
}

impl Echo {
    fn accept<const TRACE: bool>(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let n = bytes.len().min(SIZE - self.used);
            self.frame[self.used..self.used + n].copy_from_slice(&bytes[..n]);
            self.used += n;
            bytes = &bytes[n..];
            if self.used == SIZE {
                if TRACE {
                    probe::count(2);
                }
                assert_eq!(self.stream.write(&self.frame).unwrap(), SIZE, "short echo");
                if TRACE {
                    probe::sent();
                }
                self.used = 0;
            }
        }
    }

    fn epoll<const TRACE: bool>(&mut self) {
        // SAFETY: process owns epoll and socket for the entire loop. One event slot.
        unsafe {
            let fd = libc::epoll_create1(libc::EPOLL_CLOEXEC);
            assert!(fd >= 0);
            let mut event = libc::epoll_event {
                events: libc::EPOLLIN as u32,
                u64: 1,
            };
            assert_eq!(
                libc::epoll_ctl(fd, libc::EPOLL_CTL_ADD, self.stream.as_raw_fd(), &mut event),
                0
            );
            let mut buf = [0; SIZE];
            loop {
                if TRACE {
                    probe::look();
                    probe::count(9);
                }
                let n = libc::epoll_wait(fd, &mut event, 1, 0);
                assert!(n >= 0);
                if TRACE {
                    probe::turn(n == 0);
                }
                if n == 0 {
                    continue;
                }
                if TRACE {
                    probe::ready();
                    probe::resume();
                    probe::count(1);
                }
                let got = self.stream.read(&mut buf[..SIZE - self.used]).unwrap();
                if got == 0 {
                    break;
                }
                self.accept::<TRACE>(&buf[..got]);
            }
            libc::close(fd);
        }
    }

    fn run<const TRACE: bool>(&mut self, backend: &str) {
        if TRACE {
            probe::start();
        }
        match backend {
            "R-uring" => uring::serve::<TRACE>(self),
            "R-epoll" => self.epoll::<TRACE>(),
            _ => panic!("unknown backend"),
        }
        assert_eq!(self.used, 0);
        if TRACE {
            probe::finish();
        }
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args[0] == "load" {
        return generator::run(&args[1..]);
    }
    let stream = TcpListener::bind(&args[1]).unwrap().accept().unwrap().0;
    stream.set_nodelay(true).unwrap();
    stream.set_nonblocking(true).unwrap();
    let mut echo = Echo {
        stream,
        frame: [0; SIZE],
        used: 0,
    };
    if std::env::var_os("FLOOR_ROWS").is_some() {
        echo.run::<true>(&args[0]);
    } else {
        echo.run::<false>(&args[0]);
    }
}
