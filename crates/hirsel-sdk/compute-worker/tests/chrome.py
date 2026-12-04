#!/usr/bin/env python3
"""Run the dedicated-worker compute law in the host's sandboxed Chrome."""

import argparse
from functools import partial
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


class Assets(BaseHTTPRequestHandler):
    def __init__(self, sdk, *args):
        self.sdk = sdk
        super().__init__(*args)

    def do_GET(self):
        if self.path == "/":
            content_type = "text/html"
            body = b'<!doctype html><meta charset="utf-8"><title>Compute worker law</title>'
        else:
            assets = {
                "/worker.mjs": ROOT / "index.mjs",
                "/browser.mjs": ROOT / "tests/browser.mjs",
                **{"/sdk/" + file: self.sdk / file for file in ("index.js", "codec.js", "compute.wasm")},
            }
            asset = assets.get(self.path)
            if asset is None:
                self.send_error(404)
                return
            content_type = "application/wasm" if asset.suffix == ".wasm" else "text/javascript"
            body = asset.read_bytes()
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
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(Assets, args.sdk.resolve())) as server:
        serving = Thread(target=server.serve_forever)
        serving.start()
        try:
            browser_law(f"http://127.0.0.1:{server.server_port}/")
        finally:
            server.shutdown()
            serving.join()
