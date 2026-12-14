use super::*;

#[test]
fn tcp_options_validation_enforces_net1a_boundaries() {
    assert!(validate_tcp_options(&TcpOptions::defaults()));
    assert!(TcpOptions::defaults().is_default());

    let max = i32::MAX as u32;
    let valid = TcpOptions {
        nodelay: false,
        quick_ack: true,
        keepalive: Some(TcpKeepalive {
            idle_s: 1,
            interval_s: max,
            count: 3,
        }),
        user_timeout_ms: max,
        notsent_lowat: 16_384,
        recv_bytes: max,
        send_bytes: max,
        busy_poll_us: max,
        stamps: Some(TimestampConfig {
            domain: TimestampDomain::Hardware,
            mask: TimestampMask {
                rx: true,
                tx_sched: true,
                tx_sw: true,
                tx_hw: true,
                tx_ack: true,
            },
        }),
    };
    assert!(validate_tcp_options(&valid));
    assert!(!valid.is_default());

    // > i32::MAX scalar fields rejected.
    for bad in [
        TcpOptions {
            recv_bytes: max + 1,
            ..TcpOptions::defaults()
        },
        TcpOptions {
            send_bytes: max + 1,
            ..TcpOptions::defaults()
        },
        TcpOptions {
            notsent_lowat: max + 1,
            ..TcpOptions::defaults()
        },
        TcpOptions {
            user_timeout_ms: max + 1,
            ..TcpOptions::defaults()
        },
        TcpOptions {
            busy_poll_us: max + 1,
            ..TcpOptions::defaults()
        },
    ] {
        assert!(!validate_tcp_options(&bad));
    }

    // Zero or > i32::MAX keepalive fields rejected.
    for bad_ka in [
        TcpKeepalive {
            idle_s: 0,
            interval_s: 1,
            count: 1,
        },
        TcpKeepalive {
            idle_s: 1,
            interval_s: 0,
            count: 1,
        },
        TcpKeepalive {
            idle_s: 1,
            interval_s: 1,
            count: 0,
        },
        TcpKeepalive {
            idle_s: max + 1,
            interval_s: 1,
            count: 1,
        },
    ] {
        assert!(!validate_tcp_options(&TcpOptions {
            keepalive: Some(bad_ka),
            ..TcpOptions::defaults()
        }));
        assert!(!validate_tcp_option_update(TcpOptionUpdate::Keepalive(
            Some(bad_ka)
        )));
    }

    // Empty mask rejected; tx_hw under Software domain rejected.
    assert!(!validate_tcp_options(&TcpOptions {
        stamps: Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask::default(),
        }),
        ..TcpOptions::defaults()
    }));
    assert!(!validate_tcp_options(&TcpOptions {
        stamps: Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                tx_hw: true,
                ..TimestampMask::default()
            },
        }),
        ..TcpOptions::defaults()
    }));
}

#[test]
fn udp_options_validation_rejects_tx_ack_and_empty_mask() {
    assert!(validate_udp_options(32, 1536, 0, 0, 0, None));
    assert!(validate_udp_options(
        32,
        1536,
        65_536,
        65_536,
        50,
        Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                rx: true,
                ..TimestampMask::default()
            },
        })
    ));
    assert!(!validate_udp_options(
        32,
        1536,
        0,
        0,
        0,
        Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                tx_ack: true,
                ..TimestampMask::default()
            },
        })
    ));
    assert!(!validate_udp_options(
        32,
        1536,
        0,
        0,
        i32::MAX as u32 + 1,
        None
    ));
}

#[test]
fn socket_ceiling_narrow_is_monotone_and_preserves_parent() {
    assert_eq!(SocketCeiling::narrow(None, &[]), None);

    let restrictive = SocketCeiling {
        max_recv_bytes: 0,
        max_send_bytes: 0,
        max_busy_poll_us: 0,
        allow_tcp_tuning: false,
        allow_sw_stamps: false,
        allow_hw_stamps: false,
        allowed_dscp: 1,
    };
    assert!(restrictive.permits_tcp(&TcpOptions::defaults()));
    assert!(!restrictive.permits_tcp(&TcpOptions {
        nodelay: false,
        ..TcpOptions::defaults()
    }));
    assert!(!restrictive.permits_tcp(&TcpOptions {
        notsent_lowat: 16_384,
        ..TcpOptions::defaults()
    }));
    assert!(!restrictive.permits_tcp(&TcpOptions {
        recv_bytes: 4096,
        ..TcpOptions::defaults()
    }));
    assert!(!restrictive.permits_tcp(&TcpOptions {
        busy_poll_us: 10,
        ..TcpOptions::defaults()
    }));
    assert!(!restrictive.permits_tcp(&TcpOptions {
        stamps: Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                rx: true,
                ..TimestampMask::default()
            },
        }),
        ..TcpOptions::defaults()
    }));

    let mid = SocketCeiling {
        max_recv_bytes: 1_000_000,
        max_send_bytes: 500_000,
        max_busy_poll_us: 50,
        allow_tcp_tuning: true,
        allow_sw_stamps: true,
        allow_hw_stamps: false,
        allowed_dscp: 1 | 1 << 46,
    };
    // Omitting SocketCeiling retains parent ceiling (CAP-7).
    assert_eq!(SocketCeiling::narrow(Some(mid), &[]), Some(mid));
    // Supplying wider numbers never widens parent.
    let wider = SocketCeiling {
        max_recv_bytes: 9_000_000,
        max_send_bytes: 200_000,
        max_busy_poll_us: 100,
        allow_tcp_tuning: true,
        allow_sw_stamps: false,
        allow_hw_stamps: true,
        allowed_dscp: 1 << 10 | 1 << 46,
    };
    assert_eq!(
        SocketCeiling::narrow(Some(mid), &[wider]),
        Some(SocketCeiling {
            max_recv_bytes: 1_000_000,
            max_send_bytes: 200_000,
            max_busy_poll_us: 50,
            allow_tcp_tuning: true,
            allow_sw_stamps: false,
            allow_hw_stamps: false,
            allowed_dscp: 1 << 46,
        })
    );
}

#[test]
fn abi_and_wire_codecs_roundtrip_and_reject_malformed_bytes() {
    let opts = TcpOptions {
        nodelay: false,
        quick_ack: true,
        keepalive: Some(TcpKeepalive {
            idle_s: 30,
            interval_s: 5,
            count: 3,
        }),
        user_timeout_ms: 15_000,
        notsent_lowat: 16_384,
        recv_bytes: 262_144,
        send_bytes: 131_072,
        busy_poll_us: 50,
        stamps: Some(TimestampConfig {
            domain: TimestampDomain::Hardware,
            mask: TimestampMask {
                rx: true,
                tx_sched: false,
                tx_sw: true,
                tx_hw: true,
                tx_ack: true,
            },
        }),
    };
    let encoded = TcpOptionsAbi::encode(&opts, 0x1234_5678_9abc_def0);
    assert_eq!(encoded.decode(), Some((opts, 0x1234_5678_9abc_def0)));
    let mut bad_opts = encoded;
    bad_opts.words[0] |= 1 << 20;
    assert_eq!(bad_opts.decode(), None);

    let eff = TcpEffectiveOptions {
        nodelay: false,
        quick_ack_supported: true,
        keepalive: opts.keepalive,
        user_timeout_ms: 15_000,
        notsent_lowat: 16_384,
        recv_bytes_requested: 262_144,
        recv_bytes_actual: 524_288,
        send_bytes_requested: 131_072,
        send_bytes_actual: 262_144,
        busy_poll_us: 50,
        stamps: opts.stamps,
    };
    let eff_wire = encode_tcp_effective_options(&eff);
    assert_eq!(eff_wire.len(), TCP_EFFECTIVE_OPTIONS_WIRE_BYTES);
    assert_eq!(decode_tcp_effective_options(&eff_wire), Some(eff));
    assert_eq!(decode_tcp_effective_options(&eff_wire[..47]), None);
    let mut bad_eff = eff_wire;
    bad_eff[7] = 0x80; // reserved high bit in flags
    assert_eq!(decode_tcp_effective_options(&bad_eff), None);

    let info = TcpInfo {
        state: TcpState::Established,
        rtt_us: 420,
        rttvar_us: 35,
        min_rtt_us: Some(300),
        snd_mss: 1448,
        snd_cwnd_bytes: 14_480,
        snd_ssthresh_bytes: u32::MAX,
        retransmits: 2,
        reordering: Some(3),
        lost_packets: Some(0),
        unacked_packets: Some(4),
        bytes_acked: Some(1_048_576),
        bytes_sent: Some(1_052_672),
        bytes_received: Some(524_288),
        pacing_rate_bps: Some(125_000_000),
        delivery_rate_bps: Some(100_000_000),
        delivery_rate_app_limited: Some(true),
        unsent_bytes: Some(0),
        peer_window_bytes: Some(0xfedc_ba98),
    };
    let info_wire = encode_tcp_info(&info);
    assert_eq!(info_wire.len(), TCP_INFO_WIRE_BYTES);
    assert_eq!(decode_tcp_info(&info_wire), Some(info));
    assert_eq!(decode_tcp_info(&info_wire[..96]), None);
    assert_eq!(decode_tcp_info(&info_wire[..103]), None);
    let mut bad_info = info_wire;
    bad_info[0] = 99; // invalid TcpState
    assert_eq!(decode_tcp_info(&bad_info), None);

    // Darwin-shaped TcpInfo (None for Linux-only Option fields).
    let darwin_info = TcpInfo {
        state: TcpState::CloseWait,
        rtt_us: 1000,
        rttvar_us: 500,
        min_rtt_us: None,
        snd_mss: 1448,
        snd_cwnd_bytes: 65_536,
        snd_ssthresh_bytes: 131_072,
        retransmits: 0,
        reordering: None,
        lost_packets: None,
        unacked_packets: None,
        bytes_acked: None,
        bytes_sent: Some(4096),
        bytes_received: Some(8192),
        pacing_rate_bps: None,
        delivery_rate_bps: None,
        delivery_rate_app_limited: None,
        unsent_bytes: None,
        peer_window_bytes: None,
    };
    let darwin_wire = encode_tcp_info(&darwin_info);
    assert_eq!(decode_tcp_info(&darwin_wire), Some(darwin_info));
    let mut stray_unsent = darwin_wire;
    stray_unsent[96] = 1;
    assert_eq!(decode_tcp_info(&stray_unsent), None);
    let mut stray_window = darwin_wire;
    stray_window[100] = 1;
    assert_eq!(decode_tcp_info(&stray_window), None);

    let rx = RxStamp {
        domain: TimestampDomain::Software,
        quality: StampQuality::Coalesced,
        ns: 1_733_900_000_000_000_123,
    };
    assert_eq!(RxStampAbi::encode(Some(rx)).decode(), Some(Some(rx)));
    assert_eq!(RxStampAbi::encode(None).decode(), Some(None));

    let tx = TxStamp {
        key: 7,
        seq: 4095,
        stage: TxStage::Ack,
        domain: TimestampDomain::Software,
        ns: 1_733_900_000_000_000_456,
    };
    assert_eq!(TxStampAbi::encode(tx).decode(), Some(tx));

    assert_eq!(
        decode_udp_stamps_flags(encode_udp_stamps_flags(None)),
        Some(None)
    );
    let udp_st = TimestampConfig {
        domain: TimestampDomain::Hardware,
        mask: TimestampMask {
            rx: true,
            tx_sched: false,
            tx_sw: true,
            tx_hw: true,
            tx_ack: false,
        },
    };
    assert_eq!(
        decode_udp_stamps_flags(encode_udp_stamps_flags(Some(udp_st))),
        Some(Some(udp_st))
    );

    let tuned_udp =
        crate::udp::Options::with_tuning(32, 1536, 262_144, 131_072, 50, Some(udp_st)).unwrap();
    let udp_abi = UdpOptionsAbi::encode(tuned_udp, 0xfeed_face);
    assert_eq!(udp_abi.decode(), Some((tuned_udp, 0xfeed_face)));
    let [w0, w1, w2] = udp_abi.net_op_words();
    assert_eq!(w0, 32 | (1536u64 << 32));
    assert_eq!(w1, 262_144 | (131_072u64 << 32));
    assert_eq!(
        w2,
        50 | (u64::from(encode_udp_stamps_flags(Some(udp_st))) << 32)
    );
    let mut bad_udp_abi = udp_abi;
    bad_udp_abi.words[2] |= 1u64 << 63;
    assert_eq!(bad_udp_abi.decode(), None);

    // udp::Options::with_tuning + has_p3_options + SocketCeiling::permits_udp.
    let default_udp = crate::udp::Options::new(32, 1536, 0, 0).unwrap();
    assert!(!default_udp.has_p3_options());
    assert!(tuned_udp.has_p3_options());
    assert_eq!(tuned_udp.busy_poll_us(), 50);
    assert_eq!(tuned_udp.stamps(), Some(udp_st));
    assert!(
        crate::udp::Options::with_tuning(
            32,
            1536,
            0,
            0,
            0,
            Some(TimestampConfig {
                domain: TimestampDomain::Software,
                mask: TimestampMask {
                    tx_ack: true,
                    ..TimestampMask::default()
                },
            }),
        )
        .is_none()
    );

    let ceil = SocketCeiling {
        max_recv_bytes: 65_536,
        max_send_bytes: 65_536,
        max_busy_poll_us: 25,
        allow_tcp_tuning: false,
        allow_sw_stamps: true,
        allow_hw_stamps: false,
        allowed_dscp: 1,
    };
    let sw_rx = Some(TimestampConfig {
        domain: TimestampDomain::Software,
        mask: TimestampMask {
            rx: true,
            ..TimestampMask::default()
        },
    });
    assert!(ceil.permits_udp(65_536, 65_536, 25, sw_rx));
    assert!(!ceil.permits_udp(65_536, 65_536, 26, sw_rx));
    assert!(!ceil.permits_udp(65_536, 65_536, 0, Some(udp_st)));
    let no_sw = SocketCeiling {
        allow_sw_stamps: false,
        ..ceil
    };
    assert!(!no_sw.permits_udp(0, 0, 0, sw_rx));
}
