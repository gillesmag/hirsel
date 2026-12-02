/* The public layout in wayland-util.h is the ABI of the protocol objects. */
struct wl_interface {
    const char *name;
    int version;
    int method_count;
    const struct wl_message *methods;
    int event_count;
    const struct wl_message *events;
};

extern const struct wl_interface wl_registry_interface;
extern const struct wl_interface wl_surface_interface;
extern void *xkb_context_new(int flags);
extern void xkb_context_unref(void *);

static int same_name(const char *actual, const char *expected) {
    while (*expected && *actual == *expected) {
        ++actual;
        ++expected;
    }
    return *actual == *expected;
}

int hfl_system_libraries(void) {
    if (!same_name(wl_registry_interface.name, "wl_registry") ||
        !same_name(wl_surface_interface.name, "wl_surface"))
        return 1;
    void *context = xkb_context_new(0);
    if (!context)
        return 2;
    xkb_context_unref(context);
    return 0;
}
