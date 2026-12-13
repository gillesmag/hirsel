macro_rules! host_ops {
    ($($(#[$attr:meta])* $name:ident = $code:literal),+ $(,)?) => {
        $($(#[$attr])* pub const $name: u8 = $code;)+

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
    RECV_READY = 78,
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
    PROVIDE_CLOCK = 49,
    PROVIDE_RANDOM = 50,
    PROVIDE_PROCESS = 51,
    CLOCK_ADVANCE = 52,
    CLOCK_SET_WALL = 53,
    CLOCK_IDLE = 54,
    PROCESS_TRIGGER = 55,
    CLOSE_CELL = 56,
    PROVIDE_STDOUT = 57,
    PROVIDE_STDERR = 58,
    PORT_NEXT = 59,
    CALL_WORD = 60,
    CALL_PAYLOAD = 61,
    PORT_REPLY = 62,
    CLOSE_SERVED = 63,
    CLOSE_CALL = 64,
    PROVIDE_DIR = 65,
    RELEASE = 66,
    PORT_FILL = 67,
    SCRAM = 68,
    SCRAM_VERIFY = 69,
    PROVIDE_NET = 70,
    CALL_SECRET = 71,
    EXEC_SPAWN = 72,
    EXEC_WAIT = 73,
    EXEC_SIGNAL = 74,
    EXEC_NARROW = 75,
    PROVIDE_EXEC = 76,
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
    TLS_HELLO = 174,
    TLS_ACCEPT = 175,
    SCHEDULE_IMPORT_SFRAME = 177,
    SCHEDULE_SFRAME_SEALER = 178,
    SCHEDULE_SFRAME_OPENER = 179,
    SCHEDULE_SFRAME_RATCHET = 180,
    /// Value is `cols | (rows << 16)`, or 0 when unavailable.
    TERM_SIZE = 181,
    STDIN_SECRET = 182,
    SCHEDULE_NEXT_OPENER = 183,
    BOOT_NS = 184,
    CLOCK_ADVANCE_BOOT = 185,
    CHECK_LIBRARY = 186,
    COMPILER_READ_SOURCE = 187,
    SCHEDULE_SFRAME_SEND_OVERLAPS = 188,
    COMPILE_MODULE = 189,
    SHARED_RECEIVE = 190,
    SHARED_ADD = 191,
    SHARED_REMOVE = 192,
    SHARED_TAKE = 193,
    ADMIT_MODULE = 194,
    PLACES_CALL = 195,
    PLACES_NARROW = 196,
    SEED_READ = 197,
    COMPILER_EVALUATE = 198,
    UDP_TRY_RECV = 202,
    SHARED_ADD_WRITER = 203,
    SHARED_REMOVE_WRITER = 204,
    SHARED_SEND = 205,
    SHARED_COMMIT = 206,
    SHARED_WRITABLE = 207,
    SHARED_WATCH = 208,
    SHARED_RESERVE = 209,
    SHARED_FORGET = 210,
    SHARED_ADD_CREDIT = 211,
    SHARED_CREDIT = 212,
    EXEC_RESIZE = 213,
    RENAME_DIR = 214,
    DIR_WINDOWS_BACKED = 215,
    COMPILER_LIBRARY_PIPE = 216,
    COMPILER_CHECK_LIBRARY_INPUT = 217,
    NET_PERMITS_CONNECT = 218,
    CLOCK_IDLE_ARMED = 219,
    TLS_CONNECT_PROFILED = 220,
    TLS_ACCEPT_PROFILED = 221,
    PLACES_SCOPE = 222,
    HUB_CALL = 223,
    CHILD_CALL = 224,
    PLACE_LINK_OPEN = 225,
    PLACE_LINK_SEND = 226,
    PLACE_LINK_RECV = 227,
    PLACE_LINK_ACCEPT = 228,
    /// Close sides bitmask: 1 inbound, 2 outbound, 3 both.
    PLACE_LINK_CLOSE = 229,
    CONNECT_WITH = 230,
    LISTEN_WITH = 231,
    TCP_SET_OPTION = 232,
    TCP_QUICK_ACK = 233,
    TCP_OPTIONS = 234,
    TCP_INFO = 235,
    READ_INFO = 236,
    WRITE_INFO = 237,
    RECV_STAMPED = 238,
    SHARED_TAKE_STAMPED = 239,
    SHARED_SEND_STAMPED = 240,
    SHARED_TX_STAMP = 241,
    SHARED_TX_STAMPS_DROPPED = 242,
    SHARED_INFO = 243,
    NET_NARROW_CEILING = 244,
    POST_PUBLISH = 245,
    SHARED_DETACH_READER = 246,
    SHARED_DETACH_WRITER = 247,
    HANDOVER_EXCHANGE = 248,
    HANDOVER_CLAIM = 249,
    HANDOVER_INSPECT = 250,
    HANDOVER_ADOPT = 251,
    HANDOVER_META = 252,
}

// Appended OpenMode ordinals; existing cases and tapes keep their numbers.
pub const MODE_DURABLE: u8 = 5;
pub const MODE_DIRECT: u8 = 6;
pub const MODE_READ_DEVICE: u8 = 7;
pub const DEVICE_READ_UNAVAILABLE: i32 = 0x40000001;
pub const DEVICE_READ_EXTENT: u32 = 65536;
pub const DIRECT_ALIGNMENT: u64 = 4096;

/// Guest-only bit on Dir designations; providers and tapes mask it off.
pub const DIR_READ_ONLY: u64 = 1 << 62;

pub fn needs_writable_dir(op: u8, mode: u8) -> bool {
    matches!(
        op,
        MKDIR | MKDTEMP | MKSTEMP | REMOVE | REMOVE_TREE | RENAME | RENAME_DIR
    ) || (op == OPEN && !matches!(mode, 0 | MODE_READ_DEVICE))
}

pub fn valid_temp_suffix(suffix: &[u8]) -> bool {
    (1..=32).contains(&suffix.len()) && suffix.iter().all(u8::is_ascii_alphanumeric)
}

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
            | CONNECT_WITH
            | LISTEN_WITH
            | TCP_SET_OPTION
            | TCP_QUICK_ACK
            | TCP_OPTIONS
            | TCP_INFO
            | READ_INFO
            | WRITE_INFO
            | RECV_STAMPED
            | SHARED_DETACH_READER
    )
}

pub const NET_OP_ACCEPT: u64 = 3;
pub const NET_OP_UNIX_ACCEPT: u64 = 11;
pub const NET_OP_CONNECT_WITH: u64 = 31;
pub const NET_OP_LISTEN_WITH: u64 = 32;
pub const NET_OP_TCP_SET_OPTION: u64 = 33;

#[derive(Clone, Copy)]
pub enum NetCall {
    Host(u8),
    Served(u64),
}

pub fn delivers_exhausted(call: NetCall) -> bool {
    matches!(
        call,
        NetCall::Host(ACCEPT | UNIX_ACCEPT | CONNECT_WITH | LISTEN_WITH | TCP_SET_OPTION)
            | NetCall::Served(
                NET_OP_ACCEPT
                    | NET_OP_UNIX_ACCEPT
                    | NET_OP_CONNECT_WITH
                    | NET_OP_LISTEN_WITH
                    | NET_OP_TCP_SET_OPTION
            )
    )
}

pub fn unix_operation(op: u8) -> bool {
    (UNIX_CONNECT..=DATAGRAM_RECV).contains(&op)
}

pub fn udp_operation(op: u8) -> bool {
    (UDP_OPEN..=UDP_LOCAL_ADDR).contains(&op) || op == UDP_TRY_RECV
}

pub const SERVED_DIR_CLOSE: u8 = 0x70;
