from pathlib import Path


def scratch_xdg(cache, state):
    return {
        "XDG_CACHE_HOME": str(Path(cache).absolute()),
        "XDG_STATE_HOME": str(Path(state).absolute()),
    }
