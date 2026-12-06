// What runtime.o and packet_rt.o share about packets: the owner and grant
// layouts and the hidden services runtime.o lends the packet member. Types and
// declarations only; the state stays in runtime.o.
#pragma once
enum { PACKET_OK = 0, PACKET_FAULT = 255 };
enum PacketKind { PACKET_SCHEDULE, PACKET_SEALER, PACKET_OPENER };
enum { PACKET_SCHEDULE_BYTES = 512, PACKET_CIPHER_BYTES = 1024, PACKET_LEDGER_BYTES = 16 };

typedef struct {
    uint8_t bytes[32];
    uint32_t live;
} PacketGrant;
_Static_assert(sizeof(PacketGrant) == 36, "packet fixture grant width");

typedef struct {
    word handle;
    addr ledger;
    enum PacketKind kind;
} PacketOwner;

#define HIRSEL_HIDDEN __attribute__((visibility("hidden")))
// The live grant `key` names and its index, or 0.
HIRSEL_HIDDEN PacketGrant *hirsel_runtime_packet_grant(word key, uint32_t *use);
HIRSEL_HIDDEN void hirsel_runtime_packet_clear(PacketGrant *grant);
// The current payer's room.
HIRSEL_HIDDEN word hirsel_runtime_packet_room(void);
// Settle `amount` on the current payer for a block of `size` bytes.
HIRSEL_HIDDEN addr hirsel_runtime_packet_charge(word amount, word size, uint32_t align);
