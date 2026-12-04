"""Configure the pinned nginx peer and verify the shared Edge fixture over TLS."""

import gzip
import hashlib
import http.client
import json
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import time

from edge_latency_fixture import MODULE_COUNT, http_assets

NGINX_VERSION = '1.30.8'
OPENSSL_VERSION = '3.5.4'
PEER_PORT = 18443
CHECKSUM = 3186280292
HTML = '/index.html'
IMMUTABLE = 'public, max-age=31536000, immutable'
PINS = r"""Build the peer from these source archives:
  https://nginx.org/download/nginx-1.30.8.tar.gz
  SHA256 f867314ada32e717b949930859656c48a72dc6657aec598db58af2f98a40e1c1
  https://github.com/openssl/openssl/releases/download/openssl-3.5.4/openssl-3.5.4.tar.gz
  SHA256 967311f84955316969bdb1d8d4b983718ef42338639c621ec4c34fddef355e99

Unpack them side by side, then run in nginx-1.30.8:
  ./configure --with-openssl=../openssl-3.5.4 --with-http_ssl_module \
    --with-http_v2_module --with-http_v3_module --with-http_gzip_static_module \
    --without-http_rewrite_module
  make -j2
Pass --nginx /absolute/path/to/nginx-1.30.8/objs/nginx.
"""


def peer_version(binary):
    version = subprocess.run([binary, '-V'], check=True, capture_output=True, text=True).stderr
    lines = version.splitlines()
    if (f'nginx version: nginx/{NGINX_VERSION}' not in lines
            or not any(parts[:3] == ['built', 'with', 'OpenSSL'] and parts[3:4] == [OPENSSL_VERSION]
                       for parts in (line.split() for line in lines))):
        raise ValueError(f'expected nginx {NGINX_VERSION} built with OpenSSL {OPENSSL_VERSION}\n{PINS}')
    if '--with-http_gzip_static_module' not in version.split():
        raise ValueError('pinned nginx is missing http_gzip_static_module')
    return version


def asset_paths(assets):
    paths = {HTML: assets / 'index.html'}
    for module in sorted((assets / 'modules').rglob('*.js')):
        alias = http_assets.fingerprint(module.relative_to(assets), hashlib.sha256(module.read_bytes()).hexdigest())
        paths['/' + alias.as_posix()] = module
    html = paths[HTML].read_text()
    if len(paths) != MODULE_COUNT + 1 or any(f'href="{path}"' not in html for path in paths if path != HTML):
        raise ValueError('prepared asset aliases do not match the 168 preloads')
    return paths


def _openssl(work, *args):
    subprocess.run(['openssl', *args], cwd=work, check=True, capture_output=True)


def nginx_config(work, host, port, protocol, assets):
    work.mkdir()
    (work / 'logs').mkdir()
    peer_root = work / 'www'
    for url, source in assets.items():
        dest = peer_root / url.lstrip('/')
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.hardlink_to(source)
        dest.with_suffix(dest.suffix + '.gz').hardlink_to(source.with_suffix(source.suffix + '.gz'))

    _openssl(work, 'req', '-new', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
             '-noenc', '-sha256', '-days', '1', '-subj', '/CN=edge-latency fixture CA',
             '-keyout', 'ca.key', '-out', 'ca.pem')
    _openssl(work, 'req', '-new', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
             '-noenc', '-sha256', '-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost',
             '-keyout', 'leaf.key', '-out', 'leaf.csr')
    _openssl(work, 'x509', '-req', '-in', 'leaf.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key',
             '-set_serial', '2', '-copy_extensions', 'copy', '-sha256', '-days', '1', '-out', 'leaf.pem')
    _openssl(work, 'x509', '-in', 'leaf.pem', '-outform', 'DER', '-out', 'leaf.der')

    h3 = (f'listen {host}:{port} quic;\n        add_header Alt-Svc \'h3=":{port}"\';' if protocol == 'h3' else '')
    # Hirsel negotiates the hybrid group on TCP and X25519 on QUIC.
    curves = 'X25519' if protocol == 'h3' else 'X25519MLKEM768:X25519'
    config = work / 'nginx.conf'
    config.write_text(f"""
daemon off;
master_process off;
pid nginx.pid;
error_log stderr warn;
events {{ worker_connections 256; }}
http {{
    access_log off;
    sendfile on;
    types {{ text/html html; text/javascript js; }}
    server {{
        listen {host}:{port} ssl;
        {h3}
        http2 on;
        add_header_inherit merge;
        server_name localhost;
        root www;
        ssl_certificate leaf.pem;
        ssl_certificate_key leaf.key;
        ssl_protocols TLSv1.3;
        ssl_ecdh_curve {curves};
        ssl_conf_command Ciphersuites TLS_AES_128_GCM_SHA256;
        ssl_session_cache off;
        ssl_session_tickets off;
        gzip_static on;
        if_modified_since off;
        add_header Last-Modified "";
        location = /index.html {{
            add_header Cache-Control no-cache;
            add_header Vary Accept-Encoding;
        }}
        location /modules/ {{
            add_header Cache-Control "{IMMUTABLE}";
            add_header Vary Accept-Encoding;
        }}
    }}
}}
""")
    return config


def _get(host, port, url, encoding, etag=None):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    request = [
        f'GET {url} HTTP/1.1', f'Host: localhost:{port}', f'Accept-Encoding: {encoding}', 'Connection: close',
    ]
    if etag is not None:
        request.append(f'If-None-Match: {etag}')
    with socket.create_connection((host, port), timeout=10) as raw:
        with ctx.wrap_socket(raw, server_hostname='localhost') as tls:
            tls.sendall(('\r\n'.join(request) + '\r\n\r\n').encode('ascii'))
            with http.client.HTTPResponse(tls) as response:
                response.begin()
                return response.status, {key.lower(): value for key, value in response.getheaders()}, response.read()


def verify_responses(host, ports, directory):
    """Check all served bytes and cache validators before the timed browser runs."""
    for port in ports.values():
        deadline = time.monotonic() + 5
        while True:
            try:
                _get(host, port, HTML, 'gzip')
                break
            except ConnectionRefusedError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)
    sizes = {}
    seen = 0
    for url, source in asset_paths(directory).items():
        original = source.read_bytes()
        encoded = source.with_suffix(source.suffix + '.gz').read_bytes()
        if gzip.decompress(encoded) != original:
            raise ValueError(f'{url}: prepared gzip does not decode to the prepared asset')
        policy = 'no-cache' if url == HTML else IMMUTABLE
        mime = 'text/html' if url == HTML else 'text/javascript'
        for endpoint, port in ports.items():
            tags = []
            for encoding, body in [('gzip', encoded), ('identity', original)]:
                status, headers, received = _get(host, port, url, encoding)
                expected_encoding = 'gzip' if encoding == 'gzip' else None
                if (status != 200 or received != body or headers.get('content-encoding') != expected_encoding
                        or headers.get('cache-control') != policy or headers.get('content-type') != mime
                        or headers.get('vary', '').lower() != 'accept-encoding' or 'last-modified' in headers):
                    raise ValueError(f'{endpoint} {url} {encoding}: response mismatch ({status}, {headers})')
                tag = headers.get('etag', '')
                if not tag.startswith('"') or not tag.endswith('"'):
                    raise ValueError(f'{endpoint} {url} {encoding}: missing strong ETag')
                tags.append(tag)
                seen += 1
            if tags[0] == tags[1]:
                raise ValueError(f'{endpoint} {url}: the gzip and identity ETags must differ')
            if url == HTML:
                status, headers, body = _get(host, port, url, 'gzip', tags[0])
                if (status != 304 or body or headers.get('cache-control') != policy
                        or headers.get('vary', '').lower() != 'accept-encoding' or headers.get('etag') != tags[0]):
                    raise ValueError(f'{endpoint} {url}: revalidation mismatch ({status}, {headers})')
        sizes[url] = [len(encoded), len(original)]
    return {'responses_checked': seen, 'html_revalidations': len(ports), 'sizes': sizes}


if __name__ == '__main__':
    print(json.dumps(verify_responses(sys.argv[1], json.loads(sys.argv[2]), Path(sys.argv[3]))))
