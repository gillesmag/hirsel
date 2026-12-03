"""Kiln executor settings shared by preparation and the build graph."""

PRIORITY = int(read_root_config("hirsel", "priority", "50"))
if PRIORITY < 0 or PRIORITY > 99:
    fail("hirsel.priority must be from 0 to 99")

# Default soft CPU class preference for remote pool actions.
# The scheduler treats `cpu_class` as a `priority` property: matching `fast`
# workers are preferred first and actions spill immediately to `standard`
# workers when all fast workers are full. Leaving `cpu_class` unset lets
# `best_fit` pack onto an already-hot standard worker while fast workers sit
# idle. `-c hirsel.cpu_class=any` (or `""`) omits the default preference.
DEFAULT_CPU_CLASS = read_root_config("hirsel", "cpu_class", "fast")
if DEFAULT_CPU_CLASS not in ["", "any", "fast", "standard"]:
    fail("hirsel.cpu_class must be fast, standard, any, or empty")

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
    effective_class = cpu_class or ("" if DEFAULT_CPU_CLASS == "any" else DEFAULT_CPU_CLASS)
    if effective_class and (cpu_class or "cpu_class" not in properties):
        properties["cpu_class"] = effective_class
    return properties
