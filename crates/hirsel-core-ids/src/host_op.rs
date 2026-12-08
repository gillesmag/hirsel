//! Provider operation codes shared by the native ABI and the tape codec.

macro_rules! host_ops {
    ($($(#[$attr:meta])* $name:ident = $code:literal),+ $(,)?) => {
        $($(#[$attr])* pub const $name: u8 = $code;)+

        /// Every provider operation code in declaration order.
        pub const OPERATIONS: &[u8] = &[$($code),+];

        const _: () = {
            let mut used = [false; 256];
            $(
                assert!(!used[$code], concat!("duplicate host ABI request number ", stringify!($code)));
                used[$code] = true;
            )+
        };
    };
}

host_ops! {
    OPEN = 0,
    READ = 1,
    WRITE = 2,
    CLOSE = 3,
    TRY_LOCK = 4,
    UNLOCK = 5,
    MKDIR = 6,
    MKDTEMP = 7,
    REMOVE = 8,
    REMOVE_TREE = 9,
    WALL_MS = 10,
    MONO_NS = 11,
    STDOUT = 12,
    STDERR = 13,
    RENAME = 14,
    SLEEP_UNTIL = 15,
    /// A wait until the clock's wall time reaches an absolute millisecond reading.
    SLEEP_UNTIL_WALL = 77,
    SYNC = 16,
    SYNC_DIR = 17,
    RANDOM = 18,
    CONNECT = 19,
    LISTEN = 20,
    ACCEPT = 21,
    TLS_CONNECT = 22,
    SEND_SECRET = 23,
    RECV_BOUNDED = 27,
    /// A wait until a read half has bytes, end of stream or an error to report (NET-1).
    RECV_READY = 78,
    /// TLS-7 credential fetch: the provider seals the secret key itself.
    CRED_FETCH = 80,
    SEND_PAIR = 26,
    STOPPED = 28,
    STDIN_READ = 32,
    READ_AT = 37,
    WRITE_AT = 38,
    SECRET_MAC = 39,
    SECRET_KDF = 79,
    RESOLVE = 40,
    OPEN_DIR = 43,
    ENTRIES = 44,
    NEXT_ENTRIES = 45,
    STAT = 46,
    STAT_FILE = 47,
    CLOSE_ENTRIES = 48,
    // Virtual providers (core.md, Provide). The constructors and hand operations
    // change run-local state only; CLOSE_CELL is a hand's or trigger's cleanup.
    PROVIDE_CLOCK = 49,
    PROVIDE_RANDOM = 50,
    PROVIDE_PROCESS = 51,
    CLOCK_ADVANCE = 52,
    CLOCK_SET_WALL = 53,
    CLOCK_IDLE = 54,
    PROCESS_TRIGGER = 55,
    CLOSE_CELL = 56,
    // Served ports (core.md, Provide). The constructors admit the port's room;
    // PORT_NEXT waits for a call; CALL_WORD and CALL_PAYLOAD read a taken call;
    // PORT_REPLY commits it. CLOSE_SERVED seals a port and CLOSE_CALL settles an
    // unanswered call as sealed.
    PROVIDE_STDOUT = 57,
    PROVIDE_STDERR = 58,
    PORT_NEXT = 59,
    CALL_WORD = 60,
    CALL_PAYLOAD = 61,
    PORT_REPLY = 62,
    CLOSE_SERVED = 63,
    CLOSE_CALL = 64,
    // A Dir port (PROVIDE_DIR); RELEASE is a derived handle's cleanup, which
    // queues its Released notice and never waits; PORT_FILL stages reply bytes.
    PROVIDE_DIR = 65,
    RELEASE = 66,
    PORT_FILL = 67,
    // The SCRAM sink issues proof bytes on the live stream and retains a verdict key.
    SCRAM = 68,
    SCRAM_VERIFY = 69,
    // A Net port: its sockets and listeners are the port's (core.md, Provide).
    PROVIDE_NET = 70,
    CALL_SECRET = 71,
    EXEC_SPAWN = 72,
    EXEC_WAIT = 73,
    EXEC_SIGNAL = 74,
    EXEC_NARROW = 75,
    PROVIDE_EXEC = 76,
    // Unix endpoints and datagrams (NET-12 through NET-14).
    UNIX_CONNECT = 106,
    UNIX_LISTEN = 107,
    UNIX_ACCEPT = 108,
    DATAGRAM_OPEN = 109,
    DATAGRAM_BIND = 110,
    DATAGRAM_CONNECT = 111,
    DATAGRAM_SEND = 112,
    DATAGRAM_SEND_TO = 113,
    DATAGRAM_RECV = 114,
    NET_NARROW_UNIX = 115,
    LOCAL_ADDR = 116,
    PEER_ADDR = 117,
    CALL_PAYLOAD_PREFIX = 118,
    MKSTEMP = 119,
    ZERO_EXTENSION = 124,
    PROVIDE_RANDOM_TAPE = 131,
    MEDIA_AGREEMENT = 132,
    UDP_OPEN = 133,
    UDP_BIND = 134,
    UDP_BIND_GROUP = 135,
    UDP_RECV = 136,
    UDP_SEND = 137,
    UDP_LOCAL_ADDR = 138,
    UDP_FILL_PACKETS = 139,
    MEDIA_SIGN_KEY = 140,
    MEDIA_KEY_SHARE = 141,
    SCHEDULE_QUIC_INITIAL = 142,
    SCHEDULE_SEALER = 143,
    SCHEDULE_OPENER = 144,
    SCHEDULE_HEADER_MASK = 145,
    PACKET_SEAL = 146,
    PACKET_SEAL_INTO = 147,
    PACKET_OPEN = 148,
    PACKET_OPEN_INTO = 149,
    PACKET_MASK = 150,
    MEDIA_CAPTURE = 151,
    SCHEDULE_IMPORT_TRAFFIC = 152,
    SCHEDULE_TLS13 = 153,
    SCHEDULE_APPLICATION = 154,
    SCHEDULE_KEY_UPDATE = 155,
    SCHEDULE_RETIRE = 156,
    SCHEDULE_FINISHED = 157,
    SCHEDULE_VERIFY_FINISHED = 158,
    SCHEDULE_DTLS12 = 159,
    SCHEDULE_IMPORT_SRTP = 160,
    SCHEDULE_SRTP = 161,
    SCHEDULE_SPACE_INFO = 162,
    SCHEDULE_SEALER_PAIR = 163,
    UNIT_SPAWN = 164,
    CONN_SEND = 165,
    CONN_TRY_SEND = 166,
    UNIT_CANCEL = 167,
    TRY_LOCK_SHARED = 172,
    ZERO_AT = 173,
    /// TLS-9: read a ClientHello on an accepted socket and stop.
    TLS_HELLO = 174,
    /// TLS-9: complete a server handshake with a chain and a `tls_serve` key.
    TLS_ACCEPT = 175,
    /// TLS-8 T16: import SFrame base-key bytes into a schedule.
    SCHEDULE_IMPORT_SFRAME = 177,
    /// TLS-8 T16: a sealer for one KID at a schedule's step.
    SCHEDULE_SFRAME_SEALER = 178,
    /// TLS-8 T16: an opener for one KID at a schedule's step.
    SCHEDULE_SFRAME_OPENER = 179,
    /// TLS-8 T16: advance a schedule one ratchet step.
    SCHEDULE_SFRAME_RATCHET = 180,
    /// A granted terminal stream's size (`stdout.size`, `stderr.size`). The value is
    /// `cols | rows << 16`, zero when the descriptor gives no size.
    TERM_SIZE = 181,
    /// `stdin.read_secret`: one echo-off terminal line, sealed by the host.
    /// The value is the Secret's designation.
    STDIN_SECRET = 182,
    /// TLS-8: issue an opener for the next QUIC receive key phase.
    SCHEDULE_NEXT_OPENER = 183,
    /// A suspend-inclusive elapsed clock reading.
    BOOT_NS = 184,
    /// Advance a virtual clock's monotonic and suspend-inclusive readings together.
    CLOCK_ADVANCE_BOOT = 185,
    CHECK_LIBRARY = 186,
    COMPILER_READ_SOURCE = 187,
    /// TLS-8: check an SFrame send block without issuing a key.
    SCHEDULE_SFRAME_SEND_OVERLAPS = 188,
    COMPILE_MODULE = 189,
    /// NET-20: a shared receive, the sockets it takes from, and one take.
    SHARED_RECEIVE = 190,
    SHARED_ADD = 191,
    SHARED_REMOVE = 192,
    SHARED_TAKE = 193,
    ADMIT_MODULE = 194,
    /// CAP-5: one request to the launcher's `places` service.
    PLACES_CALL = 195,
    /// CAP-7: a narrower `Places` designation.
    PLACES_NARROW = 196,
    /// CAP-4: read a part of a class child's `Seed`.
    SEED_READ = 197,
    /// PACK-3 `evaluate`: run a guest's export on the hook executor.
    COMPILER_EVALUATE = 198,
    UDP_TRY_RECV = 202,
    /// NET-20: the write halves lent to a shared receive, one send or
    /// all-or-wait commit on one, and the next half that can go on.
    SHARED_ADD_WRITER = 203,
    SHARED_REMOVE_WRITER = 204,
    SHARED_SEND = 205,
    SHARED_COMMIT = 206,
    SHARED_WRITABLE = 207,
    /// NET-20: a wake for a local inbox that can be read, one for a
    /// connection that has room, and the end of either.
    SHARED_WATCH = 208,
    SHARED_RESERVE = 209,
    SHARED_FORGET = 210,
    SHARED_ADD_CREDIT = 211,
    SHARED_CREDIT = 212,
    EXEC_RESIZE = 213,
    /// Portable atomic directory move-to-absent beneath one Dir.
    RENAME_DIR = 214,
    DIR_WINDOWS_BACKED = 215,
    COMPILER_LIBRARY_PIPE = 216,
    COMPILER_CHECK_LIBRARY_INPUT = 217,
    NET_PERMITS_CONNECT = 218,
    /// A `clock.idle` wait that quiescence wakes only while a deadline is waited on.
    CLOCK_IDLE_ARMED = 219,
    TLS_CONNECT_PROFILED = 220,
    TLS_ACCEPT_PROFILED = 221,
    PLACES_SCOPE = 222,
}

// OpenMode's appended case numbers. Existing cases and tape records keep
// their ordinals.
pub const MODE_DURABLE: u8 = 5;
pub const MODE_DIRECT: u8 = 6;
pub const MODE_READ_DEVICE: u8 = 7;
pub const DEVICE_READ_UNAVAILABLE: i32 = 0x40000001;
pub const DEVICE_READ_EXTENT: u32 = 65536;
pub const DIRECT_ALIGNMENT: u64 = 4096;

/// A bit of the guest's Dir designation. Providers and tapes use only the underlying handle.
pub const DIR_READ_ONLY: u64 = 1 << 62;

/// Directory operations that need write authority and the writing modes of open.
pub fn needs_writable_dir(op: u8, mode: u8) -> bool {
    matches!(
        op,
        MKDIR | MKDTEMP | MKSTEMP | REMOVE | REMOVE_TREE | RENAME | RENAME_DIR
    ) || (op == OPEN && !matches!(mode, 0 | MODE_READ_DEVICE))
}

/// A temporary name suffix must fit the 32 bytes guaranteed at entry.
pub fn valid_temp_suffix(suffix: &[u8]) -> bool {
    (1..=32).contains(&suffix.len()) && suffix.iter().all(u8::is_ascii_alphanumeric)
}

/// The stream socket, TLS, resolver and credential operations.
pub fn net_operation(op: u8) -> bool {
    matches!(
        op,
        CONNECT
            | LISTEN
            | ACCEPT
            | LOCAL_ADDR
            | PEER_ADDR
            | RECV_BOUNDED
            | RECV_READY
            | SEND_PAIR
            | TLS_CONNECT
            | TLS_CONNECT_PROFILED
            | TLS_HELLO
            | TLS_ACCEPT
            | TLS_ACCEPT_PROFILED
            | SEND_SECRET
            | SCRAM
            | RESOLVE
            | CRED_FETCH
    )
}

/// `NetOp` ordinals (`core/core/provide.hirsel`) of `accept` and `accept_unix`.
pub const NET_OP_ACCEPT: u64 = 3;
pub const NET_OP_UNIX_ACCEPT: u64 = 11;

/// A Net call named by its provider operation code (a tape row) or, for a served Net,
/// by its `NetOp` ordinal.
#[derive(Clone, Copy)]
pub enum NetCall {
    Host(u8),
    Served(u64),
}

/// Whether a stream Net call may deliver `NetError::Exhausted` (wire `(13, 0)`): only the
/// two accepts, natively and as a served Net's reply.
pub fn delivers_exhausted(call: NetCall) -> bool {
    matches!(
        call,
        NetCall::Host(ACCEPT | UNIX_ACCEPT) | NetCall::Served(NET_OP_ACCEPT | NET_OP_UNIX_ACCEPT)
    )
}

pub fn unix_operation(op: u8) -> bool {
    (UNIX_CONNECT..=DATAGRAM_RECV).contains(&op)
}

pub fn udp_operation(op: u8) -> bool {
    (UDP_OPEN..=UDP_LOCAL_ADDR).contains(&op) || op == UDP_TRY_RECV
}

/// An explicit close on a recorded served Dir file. The close can park.
pub const SERVED_DIR_CLOSE: u8 = 0x70;
