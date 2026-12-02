static volatile int loaded;

__attribute__((objc_root_class))
@interface Fixture
+ (void)load;
@end

@implementation Fixture
+ (void)load {
    loaded = 1;
}
@end

int OBJC_touch(void) {
    return loaded;
}

__attribute__((used, section("__TEXT,__hirsel_abi")))
static const char abi[sizeof("OBJC_touch stack () -> i32\n") - 1] = "OBJC_touch stack () -> i32\n";
