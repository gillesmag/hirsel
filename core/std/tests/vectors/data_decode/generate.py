"""Supply the same declarations and document bytes as the host schema tests."""
import json
import re
from pathlib import Path

root = Path(__file__).resolve().parents[5]
schema = root / 'crates' / 'hirsel-config-schema'
# The joined declarations compile inside std. Strip its package qualifier from
# module paths, preserving comments and literals such as the hook's messages.
std_paths = re.compile(
    r'''//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|(?<![\w.])std\.(?=[a-z_]\w*\.)''',
    re.S,
)
def print_schema(path):
    print(std_paths.sub(lambda match: '' if match[0] == 'std.' else match[0], path.read_text()))


for module in ('grants', 'pkg_v1', 'user_v1', 'host_v1'):
    print_schema(schema / 'schemas' / f'{module}.hirsel')
# host_v1.Host names Platform's settings records, which the schema build appends to host_v1.
print_schema(root / 'core/programs/platform/host-settings.hirsel')
print_schema(root / 'core/programs/runner/edge-policy-schema.hirsel')
# The separate app has its own Grant declaration in the same test compilation unit.
print(re.sub(r'\bGrant\b', 'SiteGrant', (schema / 'fixtures/orders_v1.hirsel').read_text()))
for name, file in (('workspace', 'hirsel.hcfg'), ('package', 'app/hirsel.hcfg'),
                   ('config', 'config.hcfg'), ('stack', 'stack.hcfg'), ('site', 'site.hcfg')):
    source = (schema / 'fixtures' / file).read_bytes().decode('ascii')
    print(f'fn {name}_bytes() -> Bytes {{ b{json.dumps(source)} }}')
