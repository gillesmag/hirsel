/* Wire peer for the Linux archive fixtures. The test supplies the encoded Hello
 * for the compiled manifest. Each fixture issues one call at a time. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "hirsel_embed.h"

typedef struct {
    hirsel_session session;
    uint64_t now, stream, position, epoch, calls, bytes, spent_calls, spent_bytes;
    uint32_t slots[16];
    char target[128];
    uint8_t data[65536];
    size_t size;
} pipe_peer;

static inline uint32_t word32(const uint8_t *data) {
    uint32_t n;
    memcpy(&n, data, 4);
    return n;
}

static inline uint64_t word64(const uint8_t *data) {
    uint64_t n;
    memcpy(&n, data, 8);
    return n;
}

static inline void put32(uint8_t **at, uint32_t n) { memcpy(*at,&n,4); *at += 4; }
static inline void put64(uint8_t **at, uint64_t n) { memcpy(*at,&n,8); *at += 8; }

static inline void peer_send(pipe_peer *p, const uint8_t *bytes, size_t len) {
    uint64_t seq = 0;
    uint32_t ready;
    hirsel_status status;
    while ((status = hirsel_embed_v4_send(p->session,(hirsel_bytes){bytes,len})) == HIRSEL_AGAIN)
        assert(hirsel_embed_v4_wait(p->session,HIRSEL_READY_SEND,seq,10000,&seq,&ready) == HIRSEL_OK);
    assert(status == HIRSEL_OK);
}

static inline hirsel_status peer_read(pipe_peer *p) {
    hirsel_buffer out = {p->data,sizeof p->data,0};
    uint64_t seq = 0;
    uint32_t ready;
    hirsel_status status;
    while ((status = hirsel_embed_v4_recv(p->session,&out)) == HIRSEL_AGAIN) {
        status = hirsel_embed_v4_wait(p->session,HIRSEL_READY_RECV,seq,10000,&seq,&ready);
        assert(status == HIRSEL_OK || status == HIRSEL_ENDED);
    }
    p->size = out.len;
    return status;
}

static inline void peer_open(pipe_peer *p, hirsel_runtime rt, FILE *hello_file) {
    memset(p,0,sizeof *p);
    uint8_t hello[16384];
    size_t size = fread(hello,1,sizeof hello,hello_file);
    assert(feof(hello_file) && size >= 8 && word32(hello) == 0);
    uint32_t wants = word32(hello+4);
    assert(wants && wants <= 16);
    const uint8_t token[] = "0102030405060708090a0b0c0d0e0f10";
    uint64_t maximum;
    assert(hirsel_embed_v4_dial(rt, (hirsel_bytes){token, sizeof token - 1},
                               &maximum,&p->session) == HIRSEL_OK);
    assert(size <= maximum);
    peer_send(p,hello,size);
    assert(peer_read(p) == HIRSEL_OK && p->size >= 9 && word32(p->data)==4);
    size_t offset = 9 + word32(p->data+5);
    assert(offset+52 <= p->size);
    p->epoch=word64(p->data+offset);
    p->calls=word64(p->data+offset+8);
    p->bytes=word64(p->data+offset+16);
    offset += 48;
    offset += 4 + word32(p->data+offset);
    assert(offset+4 <= p->size);
    size_t n=word32(p->data+offset);
    assert(n < sizeof p->target && offset+4+n+60 == p->size);
    memcpy(p->target,p->data+offset+4,n);
    p->now=word64(p->data+offset+4+n+8);
    p->stream=rt.generation;
    for (uint32_t i=0; i<wants; ++i) {
        assert(peer_read(p)==HIRSEL_OK && p->size==12 && word32(p->data)==5 && word32(p->data+4)==0);
        p->slots[i]=word32(p->data+8);
    }
}

static inline void peer_grant(pipe_peer *p, const uint8_t *credit) {
    p->calls=word64(credit);
    p->bytes=word64(credit+8);
}

static inline void peer_credit(pipe_peer *p) {
    assert(word32(p->data)==13 && p->size==40 && word64(p->data+4)==p->epoch);
    peer_grant(p,p->data+12);
}

static inline void peer_call(pipe_peer *p, uint32_t entry, int stored, hirsel_bytes args, uint32_t deadline) {
    size_t cost = (stored ? 48 : 32) + args.len;
    assert(cost + 12 <= sizeof p->data);
    if (p->spent_calls >= p->calls || cost > p->bytes - p->spent_bytes) {
        uint8_t window[48], *at=window;
        put32(&at,12); put64(&at,p->epoch); put32(&at,1); put64(&at,cost); put32(&at,(uint32_t)cost);
        put64(&at,p->spent_calls); put64(&at,p->spent_bytes);
        put32(&at,0); /* no settled cursors */
        peer_send(p,window,sizeof window);
        while (p->spent_calls >= p->calls || cost > p->bytes - p->spent_bytes) {
            assert(peer_read(p)==HIRSEL_OK);
            peer_credit(p);
        }
    }
    uint8_t *at=p->data;
    put32(&at,1); put32(&at,1); /* Call, one CallStart */
    put32(&at,stored ? 0 : 1); put32(&at,(uint32_t)args.len);
    if (stored) {
        put64(&at,p->now); put64(&at,p->stream); put64(&at,p->position++);
    } else {
        put64(&at,p->spent_calls);
    }
    put32(&at,p->slots[entry]); put32(&at,deadline); put32(&at,(uint32_t)args.len);
    if (args.len) { memcpy(at,args.ptr,args.len); at+=args.len; }
    put32(&at,0); /* no trace context */
    put32(&at,0); /* no settled cursors */
    assert((size_t)(at-p->data)==cost+12);
    peer_send(p,p->data,(size_t)(at-p->data));
    ++p->spent_calls;
    p->spent_bytes+=cost;
}

static inline hirsel_bytes peer_outcome(pipe_peer *p) {
    for (;;) {
        assert(peer_read(p)==HIRSEL_OK);
        if (word32(p->data)==13) { peer_credit(p); continue; }
        assert(p->size>=36 && word32(p->data)==6 && word32(p->data+12)==0
               && word64(p->data+16)==0 && word32(p->data+24)==0);
        /* One Done or LocalDone, with a Returned outcome. */
        size_t start;
        if (word32(p->data+28)==1) {
            start=56;
        } else {
            assert(word32(p->data+28)==0 && word32(p->data+32)==1);
            start=44;
        }
        assert(start+8 <= p->size && word32(p->data+start)==0);
        size_t len=8 + (size_t)word32(p->data+start+4);
        size_t tail=start+len;
        if (start==56) {
            assert(tail+4 <= p->size && word32(p->data+tail)==0); /* no local replies */
            tail+=4;
        }
        assert(tail+8 <= p->size && word32(p->data+tail)==0); /* no queue replies */
        uint32_t credit=word32(p->data+tail+4);
        assert(credit<=1 && tail+8+28*credit==p->size);
        if (credit) peer_grant(p,p->data+tail+8);
        return (hirsel_bytes){p->data+start,len};
    }
}
