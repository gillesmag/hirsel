use super::{SIZE, WARM, probe::now};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

fn cpu(pid: i32) -> u64 {
    if pid == 0 {
        return 0;
    }
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: Linux process CPU clock for the child of the controller.
    assert_eq!(
        unsafe { libc::clock_gettime((!pid << 3) | 2, &mut time) },
        0
    );
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

#[derive(Default, Clone, Copy)]
struct Sample {
    due: u64,
    sent: u64,
    end: u64,
}

fn payload(i: usize) -> [u8; SIZE] {
    let mut frame = [0; SIZE];
    for (j, word) in frame.chunks_exact_mut(8).enumerate() {
        word.copy_from_slice(&((i * SIZE + j) as u64).to_le_bytes());
    }
    frame
}

fn schedule(count: usize, rate: u64, mut seed: u64) -> Vec<Sample> {
    let mut elapsed = 0.0;
    (0..count)
        .map(|_| {
            // SplitMix64. Precompute the cumulative schedule before starting the clock.
            seed = seed.wrapping_add(0x9e3779b97f4a7c15);
            let mut x = seed;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
            let uniform = (((x ^ (x >> 31)) >> 12) as f64 + 0.5) / (1u64 << 52) as f64;
            if rate > 0 {
                elapsed -= uniform.ln() * 1e9 / rate as f64;
            }
            Sample {
                due: elapsed.round() as u64,
                ..Sample::default()
            }
        })
        .collect()
}

fn drive(stream: &mut TcpStream, rows: &mut [Sample], tracing: bool) -> (u64, usize) {
    let (mut sent, mut done, mut written, mut read) = (0, 0, 0, 0);
    let mut reply = [0; SIZE];
    let mut short = 0;
    let start = now();
    while done < rows.len() {
        if sent < rows.len() && now() >= start + rows[sent].due {
            match stream.write(&payload(sent)[written..]) {
                Ok(0) => panic!("write zero"),
                Ok(n) => {
                    written += n;
                    if written == SIZE {
                        if tracing {
                            rows[sent].sent = now();
                        }
                        sent += 1;
                        written = 0;
                    } else {
                        short += 1;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => panic!("send {sent}: {e}"),
            }
        }
        if done < sent {
            match stream.read(&mut reply[read..]) {
                Ok(0) => panic!("early EOF at {done}/{sent}"),
                Ok(n) => {
                    read += n;
                    if read == SIZE {
                        rows[done].end = now();
                        assert!(reply == payload(done), "gap or mismatch at {done}");
                        read = 0;
                        done += 1;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => panic!("receive {done}: {e}"),
            }
        }
    }
    (start, short)
}

pub fn run(args: &[String]) {
    let [address, count, rate, seed, pid] = args else {
        panic!("address count rate seed server-pid");
    };
    let pid = pid.parse().unwrap();
    let rate = rate.parse().unwrap();
    let mut rows = schedule(count.parse().unwrap(), rate, seed.parse().unwrap());
    let mut warm = schedule(WARM, 100_000, 0);
    let tracing = std::env::var_os("FLOOR_ROWS").is_some();
    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_nodelay(true).unwrap();
    stream.set_nonblocking(true).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    let idle = cpu(pid);
    let before = now();
    std::thread::sleep(Duration::from_millis(30));
    let idle_ns = cpu(pid) - idle;
    let idle_wall = now() - before;
    drive(&mut stream, &mut warm, false);
    let mut meters: Vec<_> = std::env::var("FLOOR_METERS")
        .unwrap_or_default()
        .split_whitespace()
        .map(|s| {
            use std::os::fd::FromRawFd;
            // SAFETY: the controller passes one distinct inherited perf fd per meter.
            unsafe { std::fs::File::from_raw_fd(s.parse().unwrap()) }
        })
        .collect();
    let mut sample = || {
        meters
            .iter_mut()
            .map(|f| {
                let mut bytes = [0; 8];
                f.read_exact(&mut bytes).unwrap();
                u64::from_ne_bytes(bytes)
            })
            .collect::<Vec<_>>()
    };
    let initial = sample();
    let c = cpu(pid);
    let (start, short) = drive(&mut stream, &mut rows, tracing);
    let cpu_ns = cpu(pid) - c;
    let counts = sample();
    let wall = rows.last().unwrap().end - start;
    stream.shutdown(Shutdown::Write).unwrap();
    stream.set_nonblocking(false).unwrap();
    assert_eq!(stream.read(&mut [0]).unwrap(), 0, "extra bytes");
    if tracing {
        let mut out = std::io::BufWriter::new(std::fs::File::create("generator").unwrap());
        for r in &rows {
            writeln!(out, "{} {} {}", start + r.due, r.sent, r.end).unwrap();
        }
        out.flush().unwrap();
    }
    let mut times: Vec<_> = rows.iter().map(|r| r.end - start - r.due).collect();
    times.sort_unstable();
    let n = times.len();
    let q = |p: usize| times[(p * n).div_ceil(1000) - 1];
    for (a, b) in initial.into_iter().zip(counts) {
        print!("{} ", b - a);
    }
    println!(
        "{n} {short} {wall} {cpu_ns} {idle_ns} {idle_wall} {} {} {}",
        q(500usize),
        q(990),
        q(999)
    );
}
