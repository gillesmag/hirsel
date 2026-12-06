enum { PACKET_OK = 0, PACKET_FAULT = 255 };
enum PacketKind { PACKET_SCHEDULE, PACKET_SEALER, PACKET_OPENER };
enum { PACKET_SCHEDULE_BYTES = 512, PACKET_CIPHER_BYTES = 1024, PACKET_LEDGER_BYTES = 16 };

typedef struct {
    uint8_t bytes[32];
    uint32_t live;
} PacketGrant;
static PacketGrant packet_grants[2];
_Static_assert(sizeof(PacketGrant) == 36, "packet fixture grant width");

typedef struct {
    word handle;
    addr ledger;
    enum PacketKind kind;
} PacketOwner;

typedef struct {
    word value, tag, code, available;
} PacketResult;

static void clear_packet_grant(PacketGrant *grant) {
    volatile uint8_t *bytes = grant->bytes;
    for (unsigned i = 0; i < sizeof(grant->bytes); i++) bytes[i] = 0;
    grant->live = 0;
}

static void clear_packet_grants(void) {
    clear_packet_grant(&packet_grants[0]);
    clear_packet_grant(&packet_grants[1]);
}

static void reset_packets(void) {
    clear_packet_grants();
    if (hirsel_core_packet_reset) hirsel_core_packet_reset();
}

static PacketGrant *packet_grant(word key) {
    for (unsigned i = 0; i < 2; i++)
        if (key == (uintptr_t)&packet_grants[i] && packet_grants[i].live == 1) return &packet_grants[i];
    return 0;
}

static void drop_packet_grant(word key) {
    PacketGrant *grant = packet_grant(key);
    if (grant) clear_packet_grant(grant);
}

static PacketOwner *packet_owner(word ptr) {
    return (PacketOwner *)(uintptr_t)ptr;
}

static void drop_packet_owner(word ptr) {
    PacketOwner *item = packet_owner(ptr);
    switch (item->kind) {
        case PACKET_SCHEDULE: hirsel_core_packet_schedule_release(item->handle); break;
        case PACKET_SEALER: hirsel_core_packet_sealer_release(item->handle); break;
        case PACKET_OPENER: hirsel_core_packet_opener_release(item->handle); break;
    }
    if (item->ledger) free_owned(item->ledger, PACKET_LEDGER_BYTES);
    free_owned((addr)ptr, owned_charge((addr)ptr));
}

static PacketResult packet_result(word tag, word value, word available) {
    return (PacketResult){value, tag & 255, tag >> 8, available};
}

// The provider has admitted the current payer and mutated its tables. Nothing
// can switch the payer or spend room between admission and these settlements.
// Physical failure ends the invocation and wipes the tables in stop_invocation.
static addr packet_charge(word amount, word size, unsigned align) {
    addr ptr = (uintptr_t)physical_alloc(size, align, current_bytes);
    if (ptr) {
        current_bytes->room -= amount;
        owner(ptr)->charge = amount;
    }
    return ptr;
}

static word hold_packet(word handle, enum PacketKind kind, word charge) {
    addr ptr = packet_charge(charge, sizeof(PacketOwner), _Alignof(PacketOwner));
    if (ptr) *packet_owner(ptr) = (PacketOwner){.handle = handle, .kind = kind};
    return ptr;
}

static PacketResult packet_import(word profile, word suite, word key) {
    PacketGrant *grant = packet_grant(key);
    if (!grant) return packet_result(PACKET_FAULT, 0, 0);
    word handle = 0, value[2];
    word tag = hirsel_core_packet_import_traffic(profile, suite, grant - packet_grants,
        grant->bytes, sizeof(grant->bytes), current_bytes->room, &handle, value);
    if (!(tag & 256)) clear_packet_grant(grant);
    if (tag == PACKET_OK) value[0] = hold_packet(handle, PACKET_SCHEDULE, PACKET_SCHEDULE_BYTES);
    return packet_result(tag, value[0], value[1]);
}

static PacketResult packet_sealer(word ptr, word space, word domain, word floor) {
    PacketOwner *schedule = packet_owner(ptr);
    word handle = 0, value[2];
    word tag = hirsel_core_packet_sealer(schedule->handle, space, domain, floor,
        current_bytes->room, &handle, value);
    if (tag == PACKET_OK) {
        schedule->ledger = packet_charge(PACKET_LEDGER_BYTES, 1, 1);
        if (!stopped()) value[0] = hold_packet(handle, PACKET_SEALER, PACKET_CIPHER_BYTES);
    }
    return packet_result(tag, value[0], value[1]);
}

static PacketResult packet_opener(word ptr, word space) {
    word handle = 0, value[2];
    word tag = hirsel_core_packet_opener(packet_owner(ptr)->handle, space,
        current_bytes->room, &handle, value);
    if (tag == PACKET_OK) value[0] = hold_packet(handle, PACKET_OPENER, PACKET_CIPHER_BYTES);
    return packet_result(tag, value[0], value[1]);
}

static PacketResult packet_retire(word ptr, word space) {
    return packet_result(hirsel_core_packet_retire(packet_owner(ptr)->handle, space), 0, 0);
}

typedef struct {
    addr data;
    unsigned pad;
    word length, capacity;
} PacketBuffer;

static PacketBuffer packet_buffer(word ptr) {
    return (PacketBuffer){load(ptr, 4), 0, load(ptr + 8, 8), load(ptr + 16, 8)};
}

// A buffer crosses a call by address, as a MapHash does.
static const uint8_t *packet_bytes(const PacketBuffer *buffer, word at) {
    return (const uint8_t *)(uintptr_t)(buffer->data + at);
}

static PacketResult packet_seal_into(word ptr, word seq, word src, word from,
                                    word dst, word aad_at, word more) {
    PacketBuffer plain = packet_buffer(src), out = packet_buffer(dst), extra = packet_buffer(more);
    if (stopped() || from > plain.length || aad_at > out.length || out.length - aad_at != 7
        || extra.length || out.length > out.capacity
        || !fits(plain.data, plain.length) || !fits(out.data, out.capacity))
        return packet_result(PACKET_FAULT, 0, 0);
    word value[2];
    word tag = hirsel_core_packet_seal_into(packet_owner(ptr)->handle, seq, packet_bytes(&plain, from),
        plain.length - from, packet_bytes(&out, aad_at), 7, 0, 0,
        (uint8_t *)packet_bytes(&out, out.length), out.capacity - out.length, value);
    if (tag == PACKET_OK) store(dst + 8, out.length + value[0], 8);
    return packet_result(tag, value[0], value[1]);
}

static PacketResult packet_open_into(word ptr, word domain, word seq, word src,
                                    word aad_at, word at, word more, word dst) {
    PacketBuffer sealed = packet_buffer(src), out = packet_buffer(dst), extra = packet_buffer(more);
    if (stopped() || aad_at > at || at > sealed.length || at - aad_at != 7
        || extra.length || out.length > out.capacity
        || !fits(sealed.data, sealed.length) || !fits(out.data, out.capacity))
        return packet_result(PACKET_FAULT, 0, 0);
    word value[2];
    word tag = hirsel_core_packet_open_into(packet_owner(ptr)->handle, domain, seq,
        packet_bytes(&sealed, aad_at), 7, packet_bytes(&sealed, at), sealed.length - at, 0, 0,
        (uint8_t *)packet_bytes(&out, out.length), out.capacity - out.length, value);
    if (tag == PACKET_OK) store(dst + 8, out.length + value[0], 8);
    return packet_result(tag, value[0], value[1]);
}
