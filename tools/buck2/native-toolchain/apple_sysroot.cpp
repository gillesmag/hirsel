#include <TargetConditionals.h>
#include <array>
#include <cstdint>
#include <version>

static_assert(TARGET_OS_OSX == __is_target_os(macos), "wrong macOS headers");
static_assert(TARGET_OS_IPHONE == __is_target_os(ios), "wrong iOS headers");
static_assert(TARGET_OS_SIMULATOR == __is_target_environment(simulator), "wrong simulator headers");

extern "C" int print_value(std::uint64_t);
int main(int argc, char **) {
    std::array<std::uint64_t, 2> values = {10, 20};
    return print_value(values[argc % values.size()]) < 0;
}
