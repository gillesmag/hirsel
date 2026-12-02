"""Compatibility re-export of `tools.lib.hcfg` for toolchain-dist callers."""

from pathlib import Path
import sys

_ROOT = str(Path(__file__).resolve().parents[2])
if _ROOT not in sys.path:
    sys.path.insert(0, _ROOT)

from tools.lib.hcfg import *  # noqa: E402, F401, F403
