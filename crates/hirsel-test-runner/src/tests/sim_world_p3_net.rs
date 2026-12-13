#[test]
fn sim_world_p3_net_allowances_darwin_stall_stamps_and_reproducibility() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "p3_app",
        "local/p3_app",
        "1.0.0",
        r#"
            sources: [("main.hirsel", "main")],
            dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
        "#,
    );
    law.write(
        "p3_app/main.hirsel",
        r#"
type StampedJob: cross {
    sock: Socket,
    clock: Clock,
    done: Client[u64]
}

fn is_exhausted[T](take r: Result[T, NetError]) -> bool {
    match take r {
        Error(Exhausted) => true,
        _ => false,
    }
}

fn is_unsupported[T](take r: Result[T, NetError]) -> bool {
    match take r {
        Error(Other(code)) => code == net.OPTION_UNSUPPORTED,
        _ => false,
    }
}

fn is_reset[T](take r: Result[T, NetError]) -> bool {
    match take r {
        Error(Reset) => true,
        _ => false,
    }
}

fn stamped_child_unit(take job: StampedJob) -> u64 waits {
    let StampedJob(sock: take sock, clock, done) = take job
    let (take r, take w) = net.split(take sock)
    let mut rx = take r
    let _ = take w
    let mut buf: Bytes = list.with_capacity(64)
    let (n, stamp) = result.unwrap(host.recv_stamped(mut rx, mut buf, 64, At(clock, host.mono_ns(clock) + 50_000_000)))
    assert(n == 5u64)
    assert(buf == b"hello")
    let st = match stamp {
        Some(s) => s,
        None => {
            assert(false)
            RxStamp(domain: Software, quality: Unavailable, ns: 0u64)
        },
    }
    assert(st.domain == Software)
    assert(st.quality == Coalesced)
    assert(st.ns > 0u64)
    let _ = take rx
    result.unwrap(conn.send(done, st.ns))
    st.ns
}

@test
fn p3_world_sim_allowances_darwin_and_stall_deadlines(tasks: Tasks, c: Clock, n: Net) -> Result[(), ()] waits {
    let ip = net.LOCALHOST_V4
    result.unwrap(std.sim.net.configure(
        n,
        std.sim.net.Config(queue_bytes: 65536, fragment_bytes: 1460, latency_ns: 2_000_000),
    ))
    result.unwrap(std.sim.net.set_allowances(
        n,
        std.sim.net.Allowances(
            tcp_kernel_bytes: 32768u64,
            udp_kernel_bytes: 65536u64,
            busy_poll_us: 100u32,
            hw_timestamps: false,
            os_profile: std.sim.net.LinuxProfile,
        ),
    ))

    // Over-allowance busy_poll_us and hw_timestamps -> Exhausted.
    let mut bad_busy = net.tcp_defaults()
    bad_busy.busy_poll_us = 101u32
    assert(is_exhausted(host.listen_with(n, net.localhost(0), 4, bad_busy)))

    let mut bad_hw = net.tcp_defaults()
    bad_hw.stamps = Some(Stamps(
        clock: c,
        domain: Hardware,
        mask: TimestampMask(rx: true, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: false),
    ))
    assert(is_exhausted(host.listen_with(n, net.localhost(0), 4, bad_hw)))

    // Valid sized options charging 8192 + 8192 = 16384 bytes per socket.
    let mut sized = net.tcp_defaults()
    sized.recv_bytes = 8192u32
    sized.send_bytes = 8192u32
    sized.busy_poll_us = 50u32
    sized.quick_ack = true
    sized.user_timeout_ms = 50u32

    let (take listener, addr) = result.unwrap(host.listen_with(n, net.localhost(0), 4, sized))
    let mut l = take listener
    let client = result.unwrap(host.connect_with(n, addr, sized, Never))

    // Linux 2x buffer readback + full TcpInfo while peer is live.
    let eff = result.unwrap(net.tcp_options(client))
    assert(eff.recv_bytes_requested == 8192u32)
    assert(eff.recv_bytes_actual == 16384u32)
    assert(eff.send_bytes_requested == 8192u32)
    assert(eff.send_bytes_actual == 16384u32)
    assert(eff.quick_ack_supported)
    assert(eff.busy_poll_us == 50u32)
    let info = result.unwrap(net.info(client))
    assert(info.state == Established)
    assert(info.rtt_us == 4000u32)
    assert(info.snd_mss == 1460u32)
    assert(info.min_rtt_us != None)
    assert(info.delivery_rate_app_limited != None)

    // Accept inherits 16384 -> exceeds 32768 budget -> Exhausted!
    assert(is_exhausted(host.accept(mut l, Never)))

    let _ = take client
    let _ = take l

    // Darwin profile: allowance checks still fire Exhausted before Darwin OPTION_UNSUPPORTED!
    result.unwrap(std.sim.net.set_allowances(
        n,
        std.sim.net.Allowances(
            tcp_kernel_bytes: 65536u64,
            udp_kernel_bytes: 65536u64,
            busy_poll_us: 100u32,
            hw_timestamps: false,
            os_profile: std.sim.net.DarwinProfile,
        ),
    ))
    let mut d_busy_over = net.tcp_defaults()
    d_busy_over.busy_poll_us = 200u32
    assert(is_exhausted(host.listen_with(n, net.localhost(0), 4, d_busy_over)))

    let mut d_qa = net.tcp_defaults()
    d_qa.quick_ack = true
    assert(is_unsupported(host.listen_with(n, net.localhost(0), 4, d_qa)))

    let mut d_ut = net.tcp_defaults()
    d_ut.user_timeout_ms = 50u32
    assert(is_unsupported(host.listen_with(n, net.localhost(0), 4, d_ut)))

    let mut d_ok = net.tcp_defaults()
    d_ok.recv_bytes = 4096u32
    d_ok.send_bytes = 4096u32
    let (take dl, d_addr) = result.unwrap(host.listen_with(n, net.localhost(0), 4, d_ok))
    let mut dl_mut = take dl
    let dc = result.unwrap(host.connect_with(n, d_addr, d_ok, Never))
    let (take ds, _) = result.unwrap(host.accept(mut dl_mut, Never))
    let d_eff = result.unwrap(net.tcp_options(dc))
    assert(d_eff.recv_bytes_actual == 4096u32)
    assert(d_eff.send_bytes_actual == 4096u32)
    assert(!d_eff.quick_ack_supported)
    let d_info = result.unwrap(net.info(dc))
    assert(d_info.rtt_us == 4000u32)
    assert(d_info.min_rtt_us == None)
    assert(d_info.delivery_rate_bps == None)
    assert(d_info.pacing_rate_bps == None)
    let _ = take ds
    let _ = take dc
    let _ = take dl_mut

    // Back to Linux profile: Partition::Stall triggers user_timeout_ms at exact T_world (+50ms)!
    result.unwrap(std.sim.net.set_allowances(
        n,
        std.sim.net.Allowances(
            tcp_kernel_bytes: 65536u64,
            udp_kernel_bytes: 65536u64,
            busy_poll_us: 100u32,
            hw_timestamps: true,
            os_profile: std.sim.net.LinuxProfile,
        ),
    ))
    let (take sl, s_addr) = result.unwrap(host.listen(n, net.localhost(0), 4))
    let mut sl_mut = take sl
    let mut ut_opts = net.tcp_defaults()
    ut_opts.user_timeout_ms = 50u32
    let mut sc = result.unwrap(host.connect_with(n, s_addr, ut_opts, Never))
    let (take ss, _) = result.unwrap(host.accept(mut sl_mut, Never))
    let (take sc_r, take sc_w) = net.split(take sc)
    let mut sc_rx = take sc_r
    let mut sc_tx = take sc_w

    result.unwrap(std.sim.net.cut(n, ip, ip, std.sim.net.Stall))
    let t0 = host.mono_ns(c)
    assert(is_reset(host.send_pair(mut sc_tx, b"stall", b"", At(c, t0 + 200_000_000))))
    let t_reset = host.mono_ns(c)
    assert(t_reset == t0 + 50_000_000)
    let mut tmp: Bytes = list.with_capacity(8)

    let _ = take sc_rx
    let _ = take sc_tx
    let _ = take ss

    // Partition::Stall triggers keepalive (idle=1s, interval=1s, count=2 -> 3s) at exact T_world!
    result.unwrap(std.sim.net.restore(n, ip, ip))
    let mut ka_opts = net.tcp_defaults()
    ka_opts.keepalive = Some(TcpKeepalive(idle_s: 1u32, interval_s: 1u32, count: 2u32))
    let mut kc = result.unwrap(host.connect_with(n, s_addr, ka_opts, Never))
    let (take ks, _) = result.unwrap(host.accept(mut sl_mut, Never))
    let (take kc_r, take kc_w) = net.split(take kc)
    let mut kc_rx = take kc_r
    let _ = take kc_w
    let tk0 = host.mono_ns(c)
    result.unwrap(std.sim.net.cut(n, ip, ip, std.sim.net.Stall))
    assert(is_reset(host.recv_bounded(mut kc_rx, mut tmp, 8, At(c, tk0 + 10_000_000_000))))
    assert(host.mono_ns(c) == tk0 + 3_000_000_000)
    result.unwrap(std.sim.net.restore(n, ip, ip))

    let _ = take kc_rx
    let _ = take ks
    let _ = take sl_mut
    let _ = tasks
    Ok(())
}

@test
fn p3_world_sim_stamps_across_units_and_shared_receive(tasks: Tasks, c: Clock, n: Net) -> Result[(), ()] waits {
    result.unwrap(std.sim.net.configure(
        n,
        std.sim.net.Config(queue_bytes: 65536, fragment_bytes: 65536, latency_ns: 2_000_000),
    ))
    result.unwrap(std.sim.net.set_allowances(
        n,
        std.sim.net.Allowances(
            tcp_kernel_bytes: 65536u64,
            udp_kernel_bytes: 65536u64,
            busy_poll_us: 0u32,
            hw_timestamps: true,
            os_profile: std.sim.net.LinuxProfile,
        ),
    ))
    // Configure clock drift (+50_000 ppm) and a pause window so RX/TX stamps reflect Stamps.clock.
    result.unwrap(std.sim.world.set_clock_drift(n, 0u64, 50000i64))
    result.unwrap(std.sim.world.set_clock_pause(n, 0u64, 1_000_000u64, 1_500_000u64))

    let mut st_opts = net.tcp_defaults()
    st_opts.stamps = Some(Stamps(
        clock: c,
        domain: Software,
        mask: TimestampMask(rx: true, tx_sched: true, tx_sw: true, tx_hw: false, tx_ack: true),
    ))

    let (take listener, addr) = result.unwrap(host.listen_with(n, net.localhost(0), 4, st_opts))
    let mut l = take listener
    let client = result.unwrap(host.connect_with(n, addr, st_opts, Never))
    let (take server_sock, _) = result.unwrap(host.accept(mut l, Never))

    // Hand server_sock across Unit boundary; child receives with recv_stamped!
    let (tx_done, rx_done): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    let child = result.unwrap(task.spawn_unit(
        tasks,
        bytes 65536,
        StampedJob(sock: take server_sock, clock: c, done: conn.client(tx_done)),
        stamped_child_unit,
    ))

    // Send via SharedReceive.shared_send_stamped and drain TX stamps!
    let (take cr, take cw) = net.split(take client)
    let _ = take cr
    let (note_tx, note_rx): (Sender[u64], Receiver[u64]) = channel.new(16)
    let mut sr = result.unwrap(host.shared_receive(note_tx, 77u64))
    result.unwrap(host.shared_add_writer(mut sr, take cw, 11u64))
    let (committed, seq) = result.unwrap(host.shared_send_stamped(mut sr, 11u64, b"hel", b"lo"))
    assert(committed == 5u64)
    assert(seq == 4u32)

    // Query shared_info on the lent writer.
    let sinfo = result.unwrap(host.shared_info(sr, 11u64))
    assert(sinfo.state == Established)
    assert(sinfo.bytes_sent == Some(5u64))

    let child_stamp_ns = result.unwrap(conn.receive(rx_done))
    assert(result.unwrap(task.join(take child)) == child_stamp_ns)

    // Drain all 3 TX stamps (Sched, Software, Ack) queued on SharedReceive.
    let mut got_tx = 0u64
    let mut saw_sched = false
    let mut saw_sw = false
    let mut saw_ack = false
    while got_tx < 3u64 {
        match host.shared_tx_stamp(mut sr) {
            Ok(ts) => {
                assert(ts.key == 11u64)
                assert(ts.seq == 4u32)
                if ts.stage == Sched { saw_sched = true }
                if ts.stage == Software { saw_sw = true }
                if ts.stage == Ack { saw_ack = true }
                got_tx = got_tx + 1u64
            },
            Error(TimedOut) => {
                let _ = result.unwrap(channel.receive(note_rx))
            },
            Error(_) => {
                assert(false)
                got_tx = 3u64
            },
        }
    }
    assert(saw_sched && saw_sw && saw_ack)
    assert(host.shared_tx_stamps_dropped(sr) == 0u64)

    // R7 S0: detach both halves from WorldSimNet SharedReceive, rejoin, and exchange bytes.
    let c2 = result.unwrap(host.connect_with(n, addr, st_opts, Never))
    let (take s2, _) = result.unwrap(host.accept(mut l, Never))
    let (take c2r, take c2w) = net.split(take c2)
    let (take s2r, take s2w) = net.split(take s2)
    let mut s2rx = take s2r
    let mut s2tx = take s2w
    result.unwrap(host.shared_add(mut sr, take c2r, 22u64))
    result.unwrap(host.shared_add_writer(mut sr, take c2w, 22u64))
    let mut residual: Bytes = list.new()
    let c2r_det = result.unwrap(host.shared_detach_reader(mut sr, 22u64, mut residual))
    let c2w_det = result.unwrap(host.shared_detach_writer(mut sr, 22u64))
    assert(list.len(residual) == 0u64)
    let c2_rejoined = result.unwrap(net.join(take c2r_det, take c2w_det))
    let (take c2r2, take c2w2) = net.split(take c2_rejoined)
    let mut c2rx2 = take c2r2
    let mut c2tx2 = take c2w2
    let sent2 = result.unwrap(host.send_pair(mut c2tx2, b"ok", b"", Never))
    assert(sent2 == 2u64)
    let mut s2buf: Bytes = list.with_capacity(8)
    let got2 = result.unwrap(host.recv_bounded(mut s2rx, mut s2buf, 8, At(c, host.mono_ns(c) + 50_000_000)))
    assert(got2 == 2u64 && s2buf == b"ok")
    let sent_back = result.unwrap(host.send_pair(mut s2tx, b"yo", b"", Never))
    assert(sent_back == 2u64)
    let mut c2buf: Bytes = list.with_capacity(8)
    let got_back = result.unwrap(host.recv_bounded(mut c2rx2, mut c2buf, 8, At(c, host.mono_ns(c) + 50_000_000)))
    assert(got_back == 2u64 && c2buf == b"yo")
    let c2_final = result.unwrap(net.join(take c2rx2, take c2tx2))
    let rinfo = result.unwrap(net.info(c2_final))
    assert(rinfo.bytes_sent == Some(2u64))
    let _ = take c2_final
    let _ = take s2rx
    let _ = take s2tx

    let _ = take sr
    let _ = take l
    Ok(())
}
"#,
    );

    let mut digests = Vec::new();
    for _ in 0..2 {
        let (status, stdout, stderr) = driver.run_sim(
            &law,
            &[
                "test",
                "p3_app",
                "--set",
                "tests.root_limit=16777216",
                "--grant",
                "Tasks",
                "--sim",
                "--seed",
                "9541",
                "--sim-skew",
                "off",
                "--json",
            ],
        );
        assert_eq!(status, Some(0), "stdout:\n{stdout}\nstderr:\n{stderr}");
        let env: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let rows = env["result"]["tests"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{stdout}");
        let mut run_digests = Vec::new();
        for row in rows {
            assert_eq!(row["passed"], true, "{row}");
            run_digests.push(
                row["sim"]["trace_digest"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
        digests.push(run_digests);
    }
    assert_eq!(
        digests[0], digests[1],
        "identical seed must yield bit-for-bit identical trace digests"
    );
}
