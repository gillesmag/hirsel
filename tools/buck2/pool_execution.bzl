"""Kiln executor settings shared by preparation and the build graph."""

PRIORITY = int(read_root_config("hirsel", "priority", "50"))
if PRIORITY < 0 or PRIORITY > 99:
    fail("hirsel.priority must be from 0 to 99")

# The pool's own platform properties, `key=value` pairs separated by commas, from
# the gitignored `.buckconfig.local` (tools/buck2/prepare.py).
REMOTE_PROPERTIES = read_root_config("hirsel", "remote_properties", "")

def pool_properties(cpu, memory_kb, cpu_class = ""):
    properties = {
        "cpu_count": str(cpu),
        "memory_kb": str(memory_kb),
        "cpu_arch": "x86_64",
        "OSFamily": "linux",
    }
    for pair in REMOTE_PROPERTIES.split(","):
        if pair.strip():
            key, sep, value = pair.partition("=")
            if not sep:
                fail("hirsel.remote_properties must be key=value pairs: " + REMOTE_PROPERTIES)
            key = key.strip()
            if key in ["cpu_count", "memory_kb"]:
                fail("hirsel.remote_properties cannot override an execution budget: " + key)
            properties[key] = value.strip()
    if cpu_class:
        properties["cpu_class"] = cpu_class
    return properties
