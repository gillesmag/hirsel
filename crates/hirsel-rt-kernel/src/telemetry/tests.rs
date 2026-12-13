#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::unreachable,
    reason = "a test fails by panicking"
)]
use super::*;
use std::os::fd::AsFd;

fn config(ring_bytes: u32) -> Config {
    Config {
        units: 2,
        tied: 1,
        ring_bytes,
        open_spans: 8,
        counters: 4,
        histograms: 4,
    }
}

fn shared(bytes: u64) -> OwnedFd {
    crate::host::sys::shared_memory(bytes).unwrap()
}

fn mapped(config: Config) -> (Mapping, Mapping) {
    let fd = shared(config.region_bytes().unwrap());
    let reader = Mapping::open(fd.as_fd(), Some(config)).unwrap();
    for (word, value) in reader.region().words.iter().zip(config.words()) {
        word.store(value, RELAXED);
    }
    let writer = Mapping::open(fd.as_fd(), None).unwrap();
    assert_eq!(writer.region().config(), config);
    (writer, reader)
}

struct Emitted {
    name: u32,
    stamp: u64,
    body: Vec<u8>,
}

fn failed(name: u32) -> usize {
    usize::from(name & FAILED != 0)
}

fn drain(sink: &Sink, emitted: &[Emitted], next: &mut usize) {
    let mut after_loss = false;
    sink.drain(|record| match record {
        Record::Loss(loss) => {
            assert!(!after_loss, "one Loss precedes the next admitted record");
            after_loss = true;
            let count = (loss.dropped[0] + loss.dropped[1]) as usize;
            assert_ne!(count, 0);
            let skipped = &emitted[*next..*next + count];
            let mut dropped = [0; 2];
            for record in skipped {
                dropped[failed(record.name)] += 1;
            }
            assert_eq!(loss.dropped, dropped);
            assert_eq!(loss.first, skipped[0].stamp);
            assert_eq!(loss.last, skipped[count - 1].stamp);
            *next += count;
        }
        Record::Event { name, stamp, body } => {
            after_loss = false;
            let expected = &emitted[*next];
            assert_eq!(
                (name, stamp, body),
                (expected.name, expected.stamp, &expected.body[..])
            );
            *next += 1;
        }
        Record::Span { .. } => panic!("no span was closed"),
    });
    assert!(
        !after_loss,
        "a Loss is written only before an admitted record"
    );
}

#[test]
fn ring_accounts_for_every_record_and_cell_add() {
    for seed in 1..=96u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let (writer, reader) = mapped(config(8 << (seed % 10)));
        let (writer, reader) = (writer.region(), reader.region());
        let sinks = writer.sinks();
        let mut emitted: Vec<Vec<Emitted>> = (0..sinks).map(|_| Vec::new()).collect();
        let mut next = vec![0; sinks];
        let mut sums = vec![[0u64; 4]; sinks];
        let mut past = vec![0; sinks];
        for step in 0..3000 {
            let r = random();
            let at = (r >> 60) as usize % sinks;
            let sink = writer.sink(at).unwrap();
            match r % 16 {
                0..=11 => {
                    let name = (r >> 8) as u32 & (FAILED | 0xff);
                    let body: Vec<u8> = (0..(r >> 40) % 250)
                        .map(|i| (r >> (i % 56)) as u8)
                        .collect();
                    sink.emit(name, &body, step);
                    emitted[at].push(Emitted {
                        name,
                        stamp: step,
                        body,
                    });
                }
                12..=13 => {
                    let (cell, n) = ((r >> 8) % 6, r >> 16);
                    sink.add(cell as u32, n);
                    match sums[at].get_mut(cell as usize) {
                        Some(sum) => *sum = sum.wrapping_add(n),
                        None => past[at] += 1,
                    }
                }
                _ => drain(&reader.sink(at).unwrap(), &emitted[at], &mut next[at]),
            }
        }
        for at in 0..sinks {
            let sink = reader.sink(at).unwrap();
            drain(&sink, &emitted[at], &mut next[at]);
            let mut dropped = [0; 2];
            for record in &emitted[at][next[at]..] {
                dropped[failed(record.name)] += 1;
            }
            assert_eq!(sink.unreported().dropped, dropped, "seed {seed}");
            for (cell, sum) in sums[at].into_iter().enumerate() {
                assert_eq!(sink.counter(cell as u32), Some(sum), "seed {seed}");
            }
            assert_eq!(sink.cell_lost(), past[at], "seed {seed}");
        }
    }
}

#[test]
fn failed_record_survives_a_flood_of_ordinary_ones() {
    let (region, _) = mapped(config(512));
    let sink = region.region().sink(0).unwrap();
    for stamp in 0..100 {
        sink.emit(1, &[0; 8], stamp);
    }
    sink.emit(FAILED | 2, &[7; 8], 100);
    let mut names = Vec::new();
    let mut lost = 0;
    sink.drain(|record| match record {
        Record::Event { name, .. } => names.push(name),
        Record::Loss(loss) => lost += loss.dropped[0],
        Record::Span { .. } => unreachable!(),
    });
    let mut expected = vec![1; 18];
    expected.push(FAILED | 2);
    assert_eq!(names, expected);
    assert_eq!(lost, 82);
}

#[test]
fn close_measures_a_span_from_its_open_stamp() {
    let (region, _) = mapped(config(4096));
    let sink = region.region().sink(0).unwrap();
    for span in 1..=9 {
        sink.open(span, 100 * span);
    }
    assert_eq!(sink.open_lost(), 1);
    sink.close(1, 3, b"ok", 164);
    sink.close(9, 3, b"", 5000);
    sink.open(9, 6000);
    sink.open(9, 6001);
    sink.close(9, FAILED | 3, b"", 6001);
    sink.close(77, 9, b"", 7000);
    let mut spans = Vec::new();
    sink.drain(|record| match record {
        Record::Span {
            id,
            name,
            start,
            end,
            body,
        } => spans.push((id, name, start, end, body.to_vec())),
        other => panic!("{other:?}"),
    });
    assert_eq!(
        spans,
        [
            (1, 3, Some(100), 164, b"ok".to_vec()),
            (9, 3, None, 5000, vec![]),
            (9, FAILED | 3, Some(6001), 6001, vec![]),
            (77, 9, None, 7000, vec![]),
        ]
    );
    let histogram = sink.histogram(3).unwrap();
    let mut buckets = [0; BUCKETS];
    buckets[6] = 1;
    assert_eq!((histogram.sum, histogram.zero), (64, 1));
    assert_eq!(histogram.buckets, buckets);
    assert_eq!(sink.cell_lost(), 0);
    assert_eq!(sink.open_lost(), 1);
}

#[test]
fn a_record_longer_than_the_ring_discards_the_backlog() {
    let config = config(4096);
    let fd = shared(config.region_bytes().unwrap());
    let header = Mapping::open(fd.as_fd(), Some(config)).unwrap();
    for (word, value) in header.region().words.iter().zip(config.words()) {
        word.store(value, RELAXED);
    }
    let writer = Mapping::open(fd.as_fd(), None).unwrap();
    attach(0x9125, 2, config, fd.as_fd()).unwrap();
    let slot = (0..hirsel_core_telemetry_cell(u64::MAX, 0, 0))
        .find(|&r| hirsel_core_telemetry_cell(r, u64::MAX, 0) == 0x9125)
        .unwrap();
    let sink = writer.region().sink(0).unwrap();
    sink.emit(7, &[1; 8], 10);
    let head = sink.control[HEAD].load(RELAXED);
    sink.ring[head as usize % sink.ring.len()].store(EVENT | 0xffff << 16, RELAXED);
    sink.control[HEAD].store(head + HEADER, Ordering::Release);
    let mut batch = [0u8; 64];
    let drain = |batch: &mut [u8]| unsafe {
        hirsel_core_telemetry_drain(slot, 0, batch.as_mut_ptr(), batch.len() as u64)
    };
    assert_eq!(drain(&mut batch), 24);
    assert_eq!(batch[..8], (EVENT | 8 << 16 | 7 << 32).to_le_bytes());
    assert_eq!(hirsel_core_telemetry_cell(slot, u64::MAX, 4), 1);
    assert!(sink.is_empty());
    sink.emit(8, &[], 11);
    assert_eq!(drain(&mut batch), 16);
    detach(0x9125);
    let mut released = Vec::new();
    assert!(!release(|t| released.push(t)));
    assert_eq!(released, [0x9125]);
}

#[test]
fn peek_is_non_consuming_and_survives_exporter_drain() {
    let (writer, reader) = mapped(config(4096));
    let wsink = writer.region().sink(0).unwrap();
    let rsink = reader.region().sink(0).unwrap();

    wsink.emit(1, b"first", 100);
    wsink.emit(2, b"second", 200);

    let first = reader.region().peek_all(77, &[], MAX_TAIL_BYTES);
    assert!(!first.gap);
    let mut raw = first.records.as_slice();
    let (r1, n1) = decode(raw).unwrap();
    raw = &raw[n1..];
    let (r2, n2) = decode(raw).unwrap();
    assert_eq!(raw.len(), n2);
    assert_eq!(
        r1,
        Record::Event {
            name: 1,
            stamp: 100,
            body: b"first"
        }
    );
    assert_eq!(
        r2,
        Record::Event {
            name: 2,
            stamp: 200,
            body: b"second"
        }
    );

    let mut drained = Vec::new();
    rsink.drain(|r| match r {
        Record::Event { name, .. } => drained.push(name),
        _ => panic!("unexpected record"),
    });
    assert_eq!(drained, [1, 2]);
    assert!(rsink.is_empty());

    wsink.emit(3, b"third", 300);
    rsink.drain(|_| {});
    assert!(rsink.is_empty());

    let second = reader.region().peek_all(77, &first.cursor, MAX_TAIL_BYTES);
    assert!(!second.gap);
    let (r3, n3) = decode(&second.records).unwrap();
    assert_eq!(second.records.len(), n3);
    assert_eq!(
        r3,
        Record::Event {
            name: 3,
            stamp: 300,
            body: b"third"
        }
    );
}

#[test]
fn peek_detects_ring_wrap_and_resyncs() {
    let (writer, reader) = mapped(config(4096));
    let wsink = writer.region().sink(0).unwrap();
    let rsink = reader.region().sink(0).unwrap();

    wsink.emit(1, b"init", 1);
    let initial = reader.region().peek_all(5, &[], MAX_TAIL_BYTES);
    assert!(!initial.gap);

    for i in 0..400u64 {
        wsink.emit(2, &[0xAB; 32], 10 + i);
        if i % 8 == 0 {
            rsink.drain(|_| {});
        }
    }
    let after = reader.region().peek_all(5, &initial.cursor, MAX_TAIL_BYTES);
    assert!(after.gap, "overwritten cursor must report a gap");
    let mut raw = after.records.as_slice();
    while !raw.is_empty() {
        let (_, size) = decode(raw).expect("peek must never return torn records");
        raw = &raw[size..];
    }
}

#[test]
fn packed_slot_reuse_isolates_executions() {
    let (writer, reader) = mapped(config(4096));
    let wsink = writer.region().unit(0).unwrap();

    let a_start = wsink.head();
    wsink.emit(10, b"place-a-1", 10);
    wsink.emit(11, b"place-a-2", 11);
    let a_end = wsink.head();

    let b_start = wsink.head();
    wsink.emit(20, b"place-b-1", 20);
    wsink.emit(21, b"place-b-2", 21);

    let slice_a = tail::peek_spans_for_test(
        reader.region(),
        &[(1, 0, a_start, Some(a_end))],
        100,
        &[],
        MAX_TAIL_BYTES,
    );
    let mut names_a = Vec::new();
    let mut raw = slice_a.records.as_slice();
    while let Some((rec, size)) = decode(raw) {
        if let Record::Event { name, .. } = rec {
            names_a.push(name);
        }
        raw = &raw[size..];
    }
    assert_eq!(
        names_a,
        [10, 11],
        "Place A must never see Place B's records"
    );

    let slice_b = tail::peek_spans_for_test(
        reader.region(),
        &[(1, 0, b_start, None)],
        200,
        &[],
        MAX_TAIL_BYTES,
    );
    let mut names_b = Vec::new();
    let mut raw = slice_b.records.as_slice();
    while let Some((rec, size)) = decode(raw) {
        if let Record::Event { name, .. } = rec {
            names_b.push(name);
        }
        raw = &raw[size..];
    }
    assert_eq!(
        names_b,
        [20, 21],
        "Place B must never see Place A's records"
    );
}
