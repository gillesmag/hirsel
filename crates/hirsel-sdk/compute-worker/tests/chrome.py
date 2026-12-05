#!/usr/bin/env python3
"""Run the dedicated-worker compute law and the large-module page law in the host's sandboxed Chrome."""

import argparse
from functools import partial
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import subprocess
from threading import Thread
from urllib.error import HTTPError
from urllib.request import Request, urlopen


ROOT = Path(__file__).resolve().parents[1]
BROWSER = Path.home() / ".local/share/hirsel-browser/current"


def webdriver(url, method="GET", body=None):
    request = Request(url, method=method, data=None if body is None else json.dumps(body).encode(),
                      headers={"Content-Type": "application/json"})
    try:
        with urlopen(request, timeout=40) as response:
            return json.load(response)["value"]
    except HTTPError as error:
        raise RuntimeError(error.read().decode()) from error


def leb128(n):
    out = bytearray()
    while True:
        byte, n = n & 0x7F, n >> 7
        out.append(byte | (0x80 if n else 0))
        if not n:
            return bytes(out)


def assets(sdk):
    """The page, the worker law and two SDKs: the fixture's own, and under
    `/large/` the same one with its module padded by an inert custom section
    past Chrome's 8 MB limit on a synchronous main-thread instance."""
    files = {
        "/": b'<!doctype html><meta charset="utf-8"><title>Compute worker law</title>',
        "/worker.mjs": (ROOT / "index.mjs").read_bytes(),
        "/browser.mjs": (ROOT / "tests/browser.mjs").read_bytes(),
        **{"/sdk/" + file: (sdk / file).read_bytes() for file in ("index.js", "codec.js", "compute.wasm")},
    }
    name = b"padding"
    section = leb128(len(name)) + name + bytes(9 << 20)
    wasm = files["/sdk/compute.wasm"] + b"\0" + leb128(len(section)) + section
    index, n = re.subn(rb'artifactHash = "[0-9a-f]{64}"',
                       b'artifactHash = "' + sha256(wasm).hexdigest().encode() + b'"', files["/sdk/index.js"])
    if n != 1:
        raise RuntimeError("the SDK names its artifact hash once")
    files.update({"/large/index.js": index, "/large/codec.js": files["/sdk/codec.js"], "/large/compute.wasm": wasm})
    return files


class Assets(BaseHTTPRequestHandler):
    def __init__(self, files, *args):
        self.files = files
        super().__init__(*args)

    def do_GET(self):
        body = self.files.get(self.path)
        if body is None:
            self.send_error(404)
            return
        content_type = ("text/html" if self.path == "/" else
                        "application/wasm" if self.path.endswith(".wasm") else "text/javascript")
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def browser_law(page):
    with subprocess.Popen([BROWSER / "chromedriver", "--port=0"], stdout=subprocess.PIPE,
                          text=True) as driver:
        for line in driver.stdout:
            port = re.search(r"started successfully on port (\d+)", line)
            if port:
                break
        else:
            raise RuntimeError("ChromeDriver exited before listening")
        endpoint = "http://127.0.0.1:" + port[1]
        try:
            session = webdriver(endpoint + "/session", "POST", {"capabilities": {"alwaysMatch": {
                "browserName": "chrome",
                "goog:chromeOptions": {"binary": str(BROWSER / "chrome"), "args": ["--headless"]},
            }}})
            target = endpoint + "/session/" + session["sessionId"]
            try:
                webdriver(target + "/url", "POST", {"url": page})
                result = webdriver(target + "/execute/async", "POST", {"args": [], "script": """
                    const done = arguments[0];
                    import('/browser.mjs').then(module => module.runPage()).then(
                        result => done({result}), error => done({error: error.stack || String(error)}));
                """})
                if "result" not in result:
                    raise RuntimeError(result["error"])
                print(json.dumps({"chrome": session["capabilities"]["browserVersion"], **result["result"]}))
            finally:
                webdriver(target, "DELETE")
        finally:
            with urlopen(endpoint + "/shutdown", timeout=10):
                pass


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sdk", type=Path)
    args = parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(Assets, assets(args.sdk.resolve()))) as server:
        serving = Thread(target=server.serve_forever)
        serving.start()
        try:
            browser_law(f"http://127.0.0.1:{server.server_port}/")
        finally:
            server.shutdown()
            serving.join()
