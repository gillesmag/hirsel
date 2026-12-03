#include <stdio.h>
#include <inttypes.h>

int print_value(uint64_t value) {
    return fprintf(stderr, "%" PRIu64 "\n", value);
}
