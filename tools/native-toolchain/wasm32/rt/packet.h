#include "packet_owner.h"

static PacketGrant packet_grants[2];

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

// The provider has admitted the current payer and mutated its tables. Nothing
// can switch the payer or spend room between admission and these settlements.
// Physical failure ends the invocation and wipes the tables in stop_invocation.
addr hirsel_runtime_packet_charge(word amount, word size, uint32_t align) {
    addr ptr = (uintptr_t)physical_alloc(size, align, current_bytes);
    if (ptr) {
        current_bytes->room -= amount;
        owner(ptr)->charge = amount;
    }
    return ptr;
}

// The live grant `key` names, for the packet member. `use` is its index.
PacketGrant *hirsel_runtime_packet_grant(word key, uint32_t *use) {
    PacketGrant *grant = packet_grant(key);
    if (grant) *use = grant - packet_grants;
    return grant;
}

void hirsel_runtime_packet_clear(PacketGrant *grant) { clear_packet_grant(grant); }

word hirsel_runtime_packet_room(void) { return current_bytes->room; }
