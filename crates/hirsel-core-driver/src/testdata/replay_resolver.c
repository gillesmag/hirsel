#include <netdb.h>
#include <netinet/in.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#ifdef __APPLE__
/* The interposer belongs to the request launcher alone. */
__attribute__((constructor)) static void launcher_only(void) {
    unsetenv("DYLD_INSERT_LIBRARIES");
}

static int fixture_lookup(const char *name, const char *service,
                       const struct addrinfo *hints, struct addrinfo **out) {
    if (getenv("HIRSEL_NET11_OFFLINE")) {
        (void)write(2, "offline resolver called\n", 24);
        return EAI_AGAIN;
    }
    if (strcmp(name, "DUP.TEST.") != 0 || service ||
        !hints || hints->ai_socktype != SOCK_STREAM)
        return EAI_FAIL;
    static struct sockaddr_in6 v6 = { .sin6_family = AF_INET6, .sin6_addr = IN6ADDR_LOOPBACK_INIT };
    static struct sockaddr_in v4 = { .sin_family = AF_INET };
    static struct addrinfo answer[3];
    v4.sin_addr.s_addr = htonl(0xc0000211);
    answer[0] = (struct addrinfo){ .ai_family = AF_INET6, .ai_addr = (struct sockaddr *)&v6,
                                 .ai_addrlen = sizeof(v6), .ai_next = &answer[1] };
    answer[1] = answer[0];
    answer[1].ai_next = &answer[2];
    answer[2] = (struct addrinfo){ .ai_family = AF_INET, .ai_addr = (struct sockaddr *)&v4,
                                 .ai_addrlen = sizeof(v4) };
    *out = answer;
    (void)write(2, "resolver called\n", 16);
    return 0;
}
static void fixture_free(struct addrinfo *answer) { (void)answer; }

__attribute__((used, section("__DATA,__interpose")))
static const struct { const void *replacement, *original; } interpose[] = {
    { fixture_lookup, getaddrinfo }, { fixture_free, freeaddrinfo }
};
#else
#include <errno.h>
#include <nss.h>
#include <stdint.h>

/* A hosts provider, selected only in the fixture launcher. libc still sorts
 * the results as it does for an operator-configured NSS service. */
enum nss_status _nss_hirsellaw_gethostbyname4_r(
    const char *name, struct gaih_addrtuple **result, char *buffer,
    size_t length, int *error, int *host_error, int32_t *ttl) {
    if (getenv("HIRSEL_NET11_OFFLINE")) {
        (void)write(2, "offline resolver called\n", 24);
        *host_error = TRY_AGAIN;
        *error = EAGAIN;
        return NSS_STATUS_TRYAGAIN;
    }
    if (strcmp(name, "DUP.TEST.") && strcmp(name, "relative") && strcmp(name, "sts.test")) {
        *host_error = HOST_NOT_FOUND;
        return NSS_STATUS_NOTFOUND;
    }
    size_t padding = -(uintptr_t)buffer % _Alignof(struct gaih_addrtuple);
    if (length < padding + 3 * sizeof(struct gaih_addrtuple)) {
        *error = ERANGE;
        *host_error = NETDB_INTERNAL;
        return NSS_STATUS_TRYAGAIN;
    }
    struct gaih_addrtuple *rows = (void *)(buffer + padding);
    memset(rows, 0, 3 * sizeof(*rows));
    rows[0].family = AF_INET6;
    rows[0].addr[3] = htonl(1);
    rows[0].next = &rows[1];
    rows[1] = rows[0];
    rows[1].next = &rows[2];
    rows[2].family = AF_INET;
    rows[2].addr[0] = htonl(0xc0000211);
    if (ttl) *ttl = 0;
    *result = rows;
    (void)write(2, "resolver called\n", 16);
    return NSS_STATUS_SUCCESS;
}
#endif
