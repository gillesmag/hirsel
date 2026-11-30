"""Supply the pinned product projection to tests of the bootstrap reader."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

DIST = Path(__file__).resolve().parents[1] / 'toolchain-dist'
sys.path.insert(0, str(DIST))
import hcfg


def install():
    temporary = tempfile.TemporaryDirectory()
    unittest.addModuleCleanup(temporary.cleanup)
    manifest = DIST / 'product.hcfg'
    schema = 'product_v1.Product'
    key = hcfg.projection_key(schema, manifest.read_bytes())
    record = hcfg.project(manifest, schema)
    projection = Path(temporary.name) / 'product.json'
    projection.write_text(json.dumps({
        key: {'status': 0, 'stdout': json.dumps(record), 'stderr': ''},
    }))
    env = patch.dict('os.environ', HIRSEL_CONFIG_PROJECTIONS=str(projection))
    env.start()
    unittest.addModuleCleanup(env.stop)
