const POSTED_REGISTER_LAWS_SOURCE: &str = r#"
// expect: run posted_law2_causal_monotonicity(1) = 210
// expect: run posted_law3_stalled_reader_and_survivors(1) = 1046
// expect: run posted_law3_undelivered_conn_drop(1) = 1
// expect: run posted_law3_capacity_63_leaves_first_intact() = 1

type PubJob: cross {
    p: Publisher[u64],
    notify: Client[u64]
}

fn read_u64(x: u64) -> u64 noalloc {
    x
}

fn causal_publisher(take job: PubJob) -> u64 waits {
    let PubJob(p: p, notify: notify) = take job
    let mut last = 1u64
    let mut i = 1u64
    while i <= 20u64 {
        let v = posted.publish(p, shared.new(i * 10u64))
        last = v
        result.unwrap(conn.send(notify, v))
        i += 1u64
    }
    last
}

fn posted_law2_causal_monotonicity(tasks: Tasks) -> u64 waits {
    let (p, r) = posted.new(shared.new(0u64))
    let (tx, rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    let job = PubJob(p: take p, notify: take tx)
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take job, causal_publisher))
    let mut prev = 0u64
    let mut sum = 0u64
    let mut count = 0u64
    while count < 20u64 {
        let k = result.unwrap(conn.receive(rx))
        let snap = posted.read(r)
        if snap.version < k || snap.version < prev {
            fail("causal monotonicity violated")
        }
        if read_u64(snap.value) != (snap.version - 1u64) * 10u64 {
            fail("snapshot payload mismatch")
        }
        prev = snap.version
        sum += k - 1u64
        count += 1u64
    }
    let final_v = result.unwrap(task.join(take h))
    if final_v != 21u64 {
        fail("unexpected final version")
    }
    if let Some(_) = posted.read_if_newer(r, 21u64) {
        fail("unexpected version past final")
    }
    let Some(latest) = posted.read_if_newer(r, 20u64) else {
        fail("missing final version")
    }
    if latest.version != 21u64 || read_u64(latest.value) != 200u64 {
        fail("wrong final snapshot")
    }
    sum
}

type StalledJob: cross {
    send_reader: Client[Reader[List[u64]]],
    send_ack: Client[Client[u64]]
}

fn make_tag_seq(a: u64, b: u64) -> List[u64] {
    let mut out: List[u64] = list.new()
    list.push(mut out, a)
    list.push(mut out, b)
    list.push(mut out, a + b)
    out
}

fn first_word(xs: List[u64]) -> u64 noalloc {
    xs[0u64]
}

fn second_word(xs: List[u64]) -> u64 noalloc {
    xs[1u64]
}

fn stalled_helper(take job: StalledJob) -> u64 waits {
    let StalledJob(send_reader: send_reader, send_ack: send_ack) = take job
    let (ack_tx, ack_rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(send_ack, take ack_tx))
    let (p, r) = posted.new(shared.new(make_tag_seq(1u64, 3u64)))
    let r2 = posted.reader(r)
    result.unwrap(conn.send(send_reader, take r2))
    let _ = result.unwrap(conn.receive(ack_rx))
    let mut i = 2u64
    while i <= 10u64 {
        let _ = posted.publish(p, shared.new(make_tag_seq(i, 6u64)))
        i += 1u64
    }
    10u64
}

fn posted_law3_stalled_reader_and_survivors(tasks: Tasks) -> u64 waits {
    let (tx_r, rx_r): (Client[Reader[List[u64]]], Inbox[Reader[List[u64]]]) =
        result.unwrap(conn.new(1, bytes 0))
    let (tx_ack, rx_ack): (Client[Client[u64]], Inbox[Client[u64]]) =
        result.unwrap(conn.new(1, bytes 0))
    let job = StalledJob(send_reader: take tx_r, send_ack: take tx_ack)
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take job, stalled_helper))
    let ack_client = result.unwrap(conn.receive(rx_ack))
    let r = result.unwrap(conn.receive(rx_r))
    // Hold v1 across helper's publishes and exit.
    let s1 = posted.read(r)
    result.unwrap(conn.send(ack_client, 1u64))
    let done = result.unwrap(task.join(take h))
    if done != 10u64 {
        fail("helper did not finish")
    }
    // Stalled snapshot `s1` still sees exact v1 elements; `posted.read(r)` sees v10.
    let s10 = posted.read(r)
    if s1.version != 1u64 || s10.version != 10u64 {
        fail("wrong snapshot versions")
    }
    let b1 = first_word(s1.value) + second_word(s1.value)
    let b10 = first_word(s10.value) * 100u64 + second_word(s10.value)
    b10 + b1 * 10u64
}

type WrapHandles: cross {
    p: Publisher[List[u64]],
    r: Reader[List[u64]]
}

fn posted_law3_undelivered_conn_drop(_tasks: Tasks) -> u64 waits {
    let (tx, rx): (Client[WrapHandles], Inbox[WrapHandles]) =
        result.unwrap(conn.new(2, bytes 0))
    let (p, r) = posted.new(shared.new(make_tag_seq(7u64, 9u64)))
    let _ = conn.try_send(tx, WrapHandles(p: take p, r: take r))
    // Drop `tx` and `rx` without calling `conn.receive`; `packing.rs` must drop both handles.
    drop(take tx)
    drop(take rx)
    1u64
}

fn posted_law3_capacity_63_leaves_first_intact() -> u64 {
    let need = option.unwrap(charge.posted())
    if need != 64u64 {
        return 0u64
    }
    let first = shared.new(77u64)
    let Ok(Error(causes)) = isolate(
        fn() -> Result[bool, Capacity] {
            let s = shared.share(first)
            bound bytes need - 1u64 {
                let _ = posted.new(take s)
                true
            }
        },
    ) else {
        fail("expected Posted Capacity refusal")
    }
    let mut refused = false
    for cause in causes {
        if let Capacity(c) = cause.kind {
            refused = c.requested == need && c.available == need - 1u64
        }
    }
    if !refused {
        return 0u64
    }
    let (p, r) = result.unwrap(
        bound bytes need {
            posted.new(take first)
        },
    )
    let s = posted.read(r)
    let ok = s.version == 1u64 && read_u64(s.value) == 77u64
    drop(take p)
    drop(take r)
    if ok { 1u64 } else { 0u64 }
}
"#;
