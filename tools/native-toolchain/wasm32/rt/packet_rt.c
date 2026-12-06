// The packet entries of the Wasm32 compute runtime (V2 R1): their own archive
// member, so that only a module whose code names one links this member and,
// through it, the packet provider. The member keeps no state. The grants and
// the payer live in runtime.o, which lends them here through the hidden
// `hirsel_runtime_packet_*` services, so they are no part of the surface.
#include "layout.h"
#include "runtime.h"
#include "packet_owner.h"

typedef struct {
    addr data;
    unsigned pad;
    word length, capacity;
} PacketBuffer;

// R4: the entry returns the value; the tag, code and available words go to
// `invocation.result[0..2]`. The caller tests `stopped()` first, then raises
// cause 1 at its own site on tag PACKET_FAULT.
static word packet_result(word tag, word value, word available) {
    invocation.result[0] = tag & 255;
    invocation.result[1] = tag >> 8;
    invocation.result[2] = available;
    return value;
}

static word hold_packet(word handle, enum PacketKind kind, word charge) {
    addr ptr = hirsel_runtime_packet_charge(charge, sizeof(PacketOwner), _Alignof(PacketOwner));
    if (ptr) *(PacketOwner *)(uintptr_t)ptr = (PacketOwner){.handle = handle, .kind = kind};
    return ptr;
}

static PacketOwner *packet_owner(word ptr) {
    return (PacketOwner *)(uintptr_t)ptr;
}

word hirsel_rt_packet_import(word profile, word suite, word key) {
    uint32_t use = 0;
    PacketGrant *grant = hirsel_runtime_packet_grant(key, &use);
    if (!grant) return packet_result(PACKET_FAULT, 0, 0);
    word handle = 0, value[2];
    word tag = hirsel_core_packet_import_traffic(profile, suite, use, grant->bytes, sizeof(grant->bytes),
        hirsel_runtime_packet_room(), &handle, value);
    if (!(tag & 256)) hirsel_runtime_packet_clear(grant);
    if (tag == PACKET_OK) value[0] = hold_packet(handle, PACKET_SCHEDULE, PACKET_SCHEDULE_BYTES);
    return packet_result(tag, value[0], value[1]);
}

word hirsel_rt_packet_sealer(word ptr, word space, word domain, word floor) {
    PacketOwner *schedule = packet_owner(ptr);
    word handle = 0, value[2];
    word tag = hirsel_core_packet_sealer(schedule->handle, space, domain, floor,
        hirsel_runtime_packet_room(), &handle, value);
    if (tag == PACKET_OK) {
        schedule->ledger = hirsel_runtime_packet_charge(PACKET_LEDGER_BYTES, 1, 1);
        if (!stopped()) value[0] = hold_packet(handle, PACKET_SEALER, PACKET_CIPHER_BYTES);
    }
    return packet_result(tag, value[0], value[1]);
}

word hirsel_rt_packet_opener(word ptr, word space) {
    word handle = 0, value[2];
    word tag = hirsel_core_packet_opener(packet_owner(ptr)->handle, space,
        hirsel_runtime_packet_room(), &handle, value);
    if (tag == PACKET_OK) value[0] = hold_packet(handle, PACKET_OPENER, PACKET_CIPHER_BYTES);
    return packet_result(tag, value[0], value[1]);
}

word hirsel_rt_packet_retire(word ptr, word space) {
    return packet_result(hirsel_core_packet_retire(packet_owner(ptr)->handle, space), 0, 0);
}

static PacketBuffer packet_buffer(word ptr) {
    return (PacketBuffer){load(ptr, 4), 0, load(ptr + 8, 8), load(ptr + 16, 8)};
}

// A buffer crosses a call by address, as a MapHash does.
static const uint8_t *packet_bytes(const PacketBuffer *buffer, word at) {
    return (const uint8_t *)(uintptr_t)(buffer->data + at);
}

word hirsel_rt_packet_seal_into(word ptr, word seq, word src, word from, word dst, word aad_at, word more) {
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

word hirsel_rt_packet_open_into(word ptr, word domain, word seq, word src, word aad_at, word at, word more,
                                word dst) {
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
