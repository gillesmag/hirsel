use super::HostOp;
use hirsel_core_ids::native_import;

impl HostOp {
    pub const fn code(self) -> u8 {
        match self {
            Self::MlKemDraw
            | Self::SecretOfferClient
            | Self::SecretAnswerServer
            | Self::SecretFinishClient
            | Self::ScheduleTls13Pq
            | Self::MlKemShared
            | Self::SecretTicketKey
            | Self::SecretTicketSeal
            | Self::SecretTicketOpen
            | Self::Hse1Recipient
            | Self::Hse1Open
            | Self::Hse1OpenChunk
            | Self::Hse1Seal
            | Self::Hse1SealChunk => hirsel_core_ids::host_op::MEDIA_CAPTURE,
            Self::TlsAcceptWithTickets => Self::TlsAccept as u8,
            Self::TlsDerive => hirsel_core_ids::host_op::SECRET_KDF,
            Self::TlsHandshakePsk => hirsel_core_ids::host_op::MEDIA_AGREEMENT,
            Self::TlsResumptionMaster => hirsel_core_ids::host_op::MEDIA_CAPTURE,
            Self::StdinTerminal | Self::StderrTerminal => Self::StdoutTerminal as u8,
            Self::StderrSize => Self::StdoutSize as u8,
            Self::WaitUntil => Self::SleepUntil as u8,
            _ => self as u8,
        }
    }
    pub const fn adapter_symbol(self) -> Option<native_import::Symbol> {
        Some(match self {
            Self::Connect => native_import::hirsel_core_host_connect,
            Self::ConnectWith => native_import::hirsel_core_host_connect_with,
            Self::Resolve => native_import::hirsel_core_host_resolve,
            Self::CheckLibrary => native_import::hirsel_core_check_library,
            Self::CompilerLibraryPipe => native_import::hirsel_core_compiler_library_pipe,
            Self::CompilerCheckLibraryInput => {
                native_import::hirsel_core_compiler_check_library_input
            }
            Self::AdmitModule => native_import::hirsel_core_admit_module,
            Self::CompileModule => native_import::hirsel_core_compile_module,
            Self::HubCall => native_import::hirsel_core_hub_call,
            Self::ChildCall => native_import::hirsel_core_child_call,
            Self::PlaceLinkOpen => native_import::hirsel_core_place_link_open,
            Self::PlaceLinkSend => native_import::hirsel_core_place_link_send,
            Self::PlaceLinkRecv => native_import::hirsel_core_place_link_recv,
            Self::PlaceLinkAccept => native_import::hirsel_core_place_link_accept,
            Self::PlaceLinkClose => native_import::hirsel_core_place_link_close,
            Self::PlacesCall => native_import::hirsel_core_places_call,
            Self::PlacesNarrow => native_import::hirsel_core_places_narrow,
            Self::SeedRead => native_import::hirsel_core_seed_read,
            Self::PlacesScope => native_import::hirsel_core_places_scope,
            Self::CompilerEvaluate => native_import::hirsel_core_compiler_evaluate,
            Self::CompilerReadSource => native_import::hirsel_core_compiler_read_source,
            Self::CredFetch => native_import::hirsel_core_cred_fetch,
            Self::Listen => native_import::hirsel_core_host_listen,
            Self::ListenWith => native_import::hirsel_core_host_listen_with,
            Self::TcpSetOption => native_import::hirsel_core_host_tcp_set_option,
            Self::TcpQuickAck => native_import::hirsel_core_host_tcp_quick_ack,
            Self::TcpOptions => native_import::hirsel_core_net_tcp_options,
            Self::TcpInfo => native_import::hirsel_core_net_info,
            Self::ReadInfo => native_import::hirsel_core_net_read_info,
            Self::WriteInfo => native_import::hirsel_core_net_write_info,
            Self::Accept => native_import::hirsel_core_host_accept,
            Self::LocalAddr => native_import::hirsel_core_net_local_addr,
            Self::PeerAddr => native_import::hirsel_core_net_peer_addr,
            Self::RecvBounded => native_import::hirsel_core_host_recv_bounded,
            Self::RecvStamped => native_import::hirsel_core_host_recv_stamped,
            Self::RecvReady => native_import::hirsel_core_host_recv_ready,
            Self::SendPair => native_import::hirsel_core_host_send_pair,
            Self::NetNarrow => native_import::hirsel_core_net_narrow,
            Self::NetNarrowCeiling => native_import::hirsel_core_net_narrow_ceiling,
            Self::NetPermitsConnect => native_import::hirsel_core_net_permits_connect,
            Self::NetDenials => native_import::hirsel_core_net_denials,
            Self::NetNarrowBegin => native_import::hirsel_core_net_narrow_begin,
            Self::NetNarrowEnd => native_import::hirsel_core_net_narrow_end,
            Self::ExecNarrow => native_import::hirsel_core_exec_narrow,
            Self::NetNarrowTls => native_import::hirsel_core_net_narrow_tls,
            Self::NetNarrowResolve => native_import::hirsel_core_net_narrow_resolve,
            Self::UnixConnect => native_import::hirsel_core_host_connect_unix,
            Self::UnixListen => native_import::hirsel_core_host_listen_unix,
            Self::UnixAccept => native_import::hirsel_core_host_accept_unix,
            Self::DatagramOpen => native_import::hirsel_core_host_open_datagram,
            Self::DatagramBind => native_import::hirsel_core_host_bind_datagram,
            Self::DatagramConnect => native_import::hirsel_core_host_connect_datagram,
            Self::DatagramSend => native_import::hirsel_core_host_send_datagram,
            Self::DatagramSendTo => native_import::hirsel_core_host_send_to,
            Self::DatagramRecv => native_import::hirsel_core_host_recv_datagram,
            Self::UdpOpen => native_import::hirsel_core_host_udp_open,
            Self::UdpBind => native_import::hirsel_core_host_udp_bind,
            Self::UdpBindGroup => native_import::hirsel_core_host_udp_bind_group,
            Self::UdpRecv => native_import::hirsel_core_host_udp_recv,
            Self::UdpTryRecv => native_import::hirsel_core_host_udp_try_recv,
            Self::UdpSend => native_import::hirsel_core_host_udp_send,
            Self::UdpLocalAddr => native_import::hirsel_core_host_udp_local_addr,
            Self::NetNarrowUnix => native_import::hirsel_core_net_narrow_unix,
            Self::TlsConnect => native_import::hirsel_core_tls_connect_v1,
            Self::TlsConnectPresenting => native_import::hirsel_core_tls_connect_presenting_v1,
            Self::TlsHello => native_import::hirsel_core_host_tls_hello,
            Self::TlsAccept => native_import::hirsel_core_tls_accept_v1,
            Self::TlsServerName => native_import::hirsel_core_tls_server_name,
            Self::TlsAlpnOffers => native_import::hirsel_core_tls_alpn_offers,
            Self::TlsAcceptVerified => native_import::hirsel_core_tls_accept_verified_v2,
            Self::TlsVerifiedName => native_import::hirsel_core_tls_verified_name,
            Self::SendSecret => native_import::hirsel_core_host_send_secret,
            Self::SecretSeal => native_import::hirsel_core_secret_seal,
            Self::SecretNarrow => native_import::hirsel_core_secret_narrow,
            Self::SecretHmacSha1 => native_import::hirsel_core_secret_hmac_sha1,
            Self::SecretVerifyHmacSha1 => native_import::hirsel_core_secret_verify_hmac_sha1,
            Self::SecretHmac => native_import::hirsel_core_secret_hmac_sha256,
            Self::SecretDeriveHmac => native_import::hirsel_core_secret_derive_hmac_sha256,
            Self::SecretDeriveDigest => native_import::hirsel_core_secret_derive_digest,
            Self::SecretDeriveBase64 => native_import::hirsel_core_secret_derive_base64,
            Self::TlsHandshakePsk => native_import::hirsel_core_tls_handshake_psk,
            Self::TlsResumptionMaster => native_import::hirsel_core_tls_resumption_master,
            Self::TlsDerive => native_import::hirsel_core_tls_derive,
            Self::SecretDeriveHkdf => native_import::hirsel_core_secret_derive_hkdf_sha256,
            Self::SecretDeriveArgon2id => native_import::hirsel_core_secret_derive_argon2id,
            Self::SecretVerifyHmac => native_import::hirsel_core_secret_verify_hmac_sha256,
            Self::SecretHmacSha384 => native_import::hirsel_core_secret_hmac_sha384,
            Self::SecretHmacSha512 => native_import::hirsel_core_secret_hmac_sha512,
            Self::SecretVerifyHmacSha384 => native_import::hirsel_core_secret_verify_hmac_sha384,
            Self::SecretVerifyHmacSha512 => native_import::hirsel_core_secret_verify_hmac_sha512,
            Self::SecretJwsHmacSign => native_import::hirsel_core_secret_jws_hmac_sign,
            Self::SecretJwsHmacVerify => native_import::hirsel_core_secret_jws_hmac_verify,
            Self::SecretOfferClient => native_import::hirsel_core_secret_offer_client,
            Self::SecretAnswerServer => native_import::hirsel_core_secret_answer_server,
            Self::SecretFinishClient => native_import::hirsel_core_secret_finish_client,
            Self::ScheduleTls13Pq => native_import::hirsel_core_schedule_tls13_pq,
            Self::MlKemDraw => native_import::hirsel_core_mlkem_draw,
            Self::MlKemShared => native_import::hirsel_core_mlkem_shared,
            Self::SecretTicketKey => native_import::hirsel_core_secret_ticket_key,
            Self::SecretTicketSeal => native_import::hirsel_core_secret_ticket_seal,
            Self::SecretTicketOpen => native_import::hirsel_core_secret_ticket_open,
            Self::Hse1Recipient => native_import::hirsel_core_hse1_recipient,
            Self::Hse1Open => native_import::hirsel_core_hse1_open,
            Self::Hse1OpenChunk => native_import::hirsel_core_hse1_open_chunk,
            Self::Hse1Seal => native_import::hirsel_core_hse1_seal,
            Self::Hse1SealChunk => native_import::hirsel_core_hse1_seal_chunk,
            Self::TlsAcceptWithTickets => native_import::hirsel_core_tls_accept_with_tickets,
            Self::SecretWrap => native_import::hirsel_core_secret_wrap,
            Self::SecretUnwrap => native_import::hirsel_core_secret_unwrap,
            Self::SecretSign => native_import::hirsel_core_secret_sign,
            Self::SecretSignTlsServerVerify => {
                native_import::hirsel_core_secret_sign_tls_server_verify
            }
            Self::SecretSignKey => native_import::hirsel_core_secret_sign_key,
            Self::SecretPublicKey => native_import::hirsel_core_secret_public_key,
            Self::SecretSignKeyFromSeed => native_import::hirsel_core_secret_sign_key_from_seed,
            Self::SecretKeyShare => native_import::hirsel_core_secret_key_share,
            Self::SecretAgree => native_import::hirsel_core_secret_agree,
            Self::ScheduleQuicInitial => native_import::hirsel_core_schedule_quic_initial,
            Self::ScheduleImportTraffic => native_import::hirsel_core_schedule_import_traffic,
            Self::ScheduleTls13 => native_import::hirsel_core_schedule_tls13,
            Self::ScheduleApplication => native_import::hirsel_core_schedule_application,
            Self::ScheduleKeyUpdate => native_import::hirsel_core_schedule_key_update,
            Self::ScheduleRetire => native_import::hirsel_core_schedule_retire,
            Self::ScheduleFinished => native_import::hirsel_core_schedule_finished,
            Self::ScheduleVerifyFinished => native_import::hirsel_core_schedule_verify_finished,
            Self::ScheduleDtls12 => native_import::hirsel_core_schedule_dtls12,
            Self::ScheduleImportSrtp => native_import::hirsel_core_schedule_import_srtp,
            Self::ScheduleSrtp => native_import::hirsel_core_schedule_srtp,
            Self::ScheduleSpaceInfo => native_import::hirsel_core_schedule_space_info,
            Self::ScheduleSealerPair => native_import::hirsel_core_schedule_sealer_pair,
            Self::ScheduleImportSframe => native_import::hirsel_core_schedule_import_sframe,
            Self::ScheduleSframeSealer => native_import::hirsel_core_schedule_sframe_sealer,
            Self::ScheduleSframeOpener => native_import::hirsel_core_schedule_sframe_opener,
            Self::ScheduleSframeSendOverlaps => {
                native_import::hirsel_core_schedule_sframe_send_overlaps
            }
            Self::ScheduleSframeRatchet => native_import::hirsel_core_schedule_sframe_ratchet,
            Self::ScheduleSealer => native_import::hirsel_core_schedule_sealer,
            Self::ScheduleOpener => native_import::hirsel_core_schedule_opener,
            Self::ScheduleNextOpener => native_import::hirsel_core_schedule_next_opener,
            Self::ScheduleHeaderMask => native_import::hirsel_core_schedule_header_mask,
            Self::PacketSeal => native_import::hirsel_core_packet_seal,
            Self::PacketSealInto => native_import::hirsel_core_packet_seal_into,
            Self::PacketOpen => native_import::hirsel_core_packet_open,
            Self::PacketOpenInto => native_import::hirsel_core_packet_open_into,
            Self::PacketMask => native_import::hirsel_core_packet_mask,
            Self::SecretAeadSeal => native_import::hirsel_core_secret_aead_seal,
            Self::SecretAeadOpen => native_import::hirsel_core_secret_aead_open,
            Self::NetSplit => native_import::hirsel_core_net_split,
            Self::NetJoin => native_import::hirsel_core_net_join,
            Self::SharedReceive => native_import::hirsel_core_host_shared_receive,
            Self::SharedAdd => native_import::hirsel_core_host_shared_add,
            Self::SharedRemove => native_import::hirsel_core_host_shared_remove,
            Self::HandoverExchange => native_import::hirsel_core_host_handover_exchange,
            Self::HandoverClaim => native_import::hirsel_core_host_handover_claim,
            Self::HandoverInspect => native_import::hirsel_core_host_handover_inspect,
            Self::HandoverAdopt => native_import::hirsel_core_host_handover_adopt,
            Self::HandoverMeta => native_import::hirsel_core_host_handover_meta,
            Self::SharedDetachReader => native_import::hirsel_core_host_shared_detach_reader,
            Self::SharedTake => native_import::hirsel_core_host_shared_take,
            Self::SharedTakeStamped => native_import::hirsel_core_host_shared_take_stamped,
            Self::SharedAddWriter => native_import::hirsel_core_host_shared_add_writer,
            Self::SharedRemoveWriter => native_import::hirsel_core_host_shared_remove_writer,
            Self::SharedDetachWriter => native_import::hirsel_core_host_shared_detach_writer,
            Self::SharedSend => native_import::hirsel_core_host_shared_send,
            Self::SharedSendStamped => native_import::hirsel_core_host_shared_send_stamped,
            Self::SharedTxStamp => native_import::hirsel_core_host_shared_tx_stamp,
            Self::SharedTxStampsDropped => native_import::hirsel_core_host_shared_tx_stamps_dropped,
            Self::SharedInfo => native_import::hirsel_core_host_shared_info,
            Self::SharedCommit => native_import::hirsel_core_host_shared_commit,
            Self::SharedWritable => native_import::hirsel_core_host_shared_writable,
            Self::SharedWatch => native_import::hirsel_core_host_shared_watch,
            Self::SharedReserve => native_import::hirsel_core_host_shared_reserve,
            Self::SharedAddCredit => native_import::hirsel_core_host_shared_add_credit,
            Self::SharedCredit => native_import::hirsel_core_host_shared_credit,
            Self::SharedForget => native_import::hirsel_core_host_shared_forget,
            Self::ScramSha256 => native_import::hirsel_core_scram_sha256,
            Self::ScramFinalLen => native_import::hirsel_core_scram_final_len,
            Self::ScramVerify => native_import::hirsel_core_scram_verify,
            Self::SecretRedactor => native_import::hirsel_core_secret_redactor,
            Self::SecretRedactorAdd => native_import::hirsel_core_secret_redactor_add,
            Self::SecretRedact => native_import::hirsel_core_secret_redact,
            Self::SecretRedactFinish => native_import::hirsel_core_secret_redact_finish,
            Self::StdinRead => native_import::hirsel_core_stdin_read,
            Self::StdinSecret => native_import::hirsel_core_stdin_read_secret,
            Self::EnvGet => native_import::hirsel_core_env_get,
            Self::EnvLen => native_import::hirsel_core_env_len,
            Self::EnvName => native_import::hirsel_core_env_name,
            Self::EnvNarrow => native_import::hirsel_core_env_narrow,
            Self::ProvideClock => native_import::hirsel_core_provide_clock,
            Self::ProvideRandom => native_import::hirsel_core_provide_random,
            Self::ProvideRandomTape => native_import::hirsel_core_provide_random_tape,
            Self::ProvideProcess => native_import::hirsel_core_provide_process,
            Self::ClockAdvance => native_import::hirsel_core_clock_advance_to,
            Self::ClockAdvanceBoot => native_import::hirsel_core_clock_advance_to_with_boot,
            Self::ClockSetWall => native_import::hirsel_core_clock_set_wall,
            Self::ClockIdle => native_import::hirsel_core_clock_idle,
            Self::ClockIdleArmed => native_import::hirsel_core_clock_idle_armed,
            Self::ProcessTrigger => native_import::hirsel_core_process_trigger,
            Self::ProvideStdout => native_import::hirsel_core_provide_stdout,
            Self::ProvideStderr => native_import::hirsel_core_provide_stderr,
            Self::PortNext => native_import::hirsel_core_port_next,
            Self::CallWord => native_import::hirsel_core_call_word,
            Self::CallSecret => native_import::hirsel_core_call_secret,
            Self::ExecSpawn => native_import::hirsel_core_exec_spawn,
            Self::ExecWait => native_import::hirsel_core_exec_wait,
            Self::ExecSignal => native_import::hirsel_core_exec_signal,
            Self::ExecResize => native_import::hirsel_core_exec_resize,
            Self::CallPayload => native_import::hirsel_core_call_payload,
            Self::CallPayloadPrefix => native_import::hirsel_core_call_payload_prefix,
            Self::PortReply => native_import::hirsel_core_port_reply,
            Self::ProvideDir => native_import::hirsel_core_provide_dir,
            Self::ProvideNet => native_import::hirsel_core_provide_net,
            Self::ProvideExec => native_import::hirsel_core_provide_exec,
            Self::PortFill => native_import::hirsel_core_port_fill,
            Self::UdpFillPackets => native_import::hirsel_core_udp_fill_packets,
            Self::StdinTerminal | Self::StdoutTerminal | Self::StderrTerminal => {
                native_import::hirsel_core_stream_is_terminal
            }
            Self::StdoutSize | Self::StderrSize => native_import::hirsel_core_stream_size,
            Self::ZeroAt
            | Self::ReadAt
            | Self::WriteAt
            | Self::Rename
            | Self::RenameDir
            | Self::SleepUntil
            | Self::WaitUntil
            | Self::SleepUntilWall
            | Self::Open
            | Self::Read
            | Self::Write
            | Self::Close
            | Self::TryLock
            | Self::TryLockShared
            | Self::Unlock
            | Self::Mkdir
            | Self::Mkdtemp
            | Self::Mkstemp
            | Self::Remove
            | Self::RemoveTree
            | Self::WallMs
            | Self::MonoNs
            | Self::BootNs
            | Self::Stdout
            | Self::Stderr
            | Self::Sync
            | Self::SyncDir
            | Self::ZeroExtension
            | Self::DirWindowsBacked
            | Self::Random
            | Self::Stopped
            | Self::OpenDir
            | Self::Entries
            | Self::NextEntries
            | Self::Stat
            | Self::StatFile => return None,
        })
    }

    pub const fn returnable_symbol(self) -> Option<native_import::Symbol> {
        match self {
            Self::RecvBounded => Some(native_import::hirsel_core_host_recv_bounded_rec),
            Self::RecvReady => Some(native_import::hirsel_core_host_recv_ready_rec),
            Self::SendPair => Some(native_import::hirsel_core_host_send_pair_rec),
            _ => None,
        }
    }
}

pub fn host_drop_symbol(handle: hirsel_core_layout::Handle) -> Option<native_import::Symbol> {
    use hirsel_core_layout::Handle;
    Some(match handle {
        Handle::HostFile => native_import::hirsel_core_hostfile_drop,
        Handle::Socket => native_import::hirsel_core_socket_drop,
        Handle::Secret => native_import::hirsel_core_secret_drop,
        Handle::Media => native_import::hirsel_core_media_drop,
        _ => return None,
    })
}
