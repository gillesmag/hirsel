"""Drive sandboxed Chromium inside the shaped link client namespace."""

import json
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlsplit

cfg = json.loads(Path(sys.argv[1]).read_text())

def wd(base, method, path, payload=None):
    body = None if payload is None else json.dumps(payload).encode()
    headers = {"Content-Type": "application/json"} if body is not None else {}
    req = urllib.request.Request(base + path, data=body, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return json.loads(r.read().decode())
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"WebDriver {method} {path} HTTP {exc.code}: {detail}") from exc

def collect_metrics(base, sid):
    deadline = time.monotonic() + 30.0
    ready = None
    while time.monotonic() < deadline:
        ready = wd(base, "POST", f"/session/{sid}/execute/sync", {
            "script": "return window.__esmBenchReady || null;", "args": [],
        })["value"]
        if ready is not None:
            break
        time.sleep(0.01)
    perf = wd(base, "POST", f"/session/{sid}/execute/sync", {
        "script": """
            const nav = performance.getEntriesByType('navigation')[0];
            const res = performance.getEntriesByType('resource');
            const protocols = {};
            const resources = {};
            const otherResources = {};
            let netReqs = 0, cachedReqs = 0, transferBytes = 0, encodedBytes = 0, decodedBytes = 0;
            for (const r of res) {
                const path = new URL(r.name).pathname;
                if (!path.startsWith('/modules/')) {
                    otherResources[path] = r.transferSize;
                    continue;
                }
                const p = r.nextHopProtocol || 'cache';
                protocols[p] = (protocols[p] || 0) + 1;
                if (r.transferSize > 0) netReqs++; else cachedReqs++;
                transferBytes += r.transferSize || 0;
                encodedBytes += r.encodedBodySize || 0;
                decodedBytes += r.decodedBodySize || 0;
                resources[path] = [r.encodedBodySize, r.decodedBodySize];
            }
            return {
                navProtocol: nav ? nav.nextHopProtocol : '',
                navTransferSize: nav ? nav.transferSize : 0,
                navEncodedBytes: nav ? nav.encodedBodySize : 0,
                navDecodedBytes: nav ? nav.decodedBodySize : 0,
                domContentLoadedMs: nav ? nav.domContentLoadedEventEnd : 0,
                loadEventEndMs: nav ? nav.loadEventEnd : 0,
                responseStartMs: nav ? nav.responseStart : 0,
                resourceCount: netReqs + cachedReqs,
                networkResources: netReqs,
                cachedResources: cachedReqs,
                transferBytes: transferBytes + (nav ? nav.transferSize : 0),
                encodedBytes: encodedBytes + (nav ? nav.encodedBodySize : 0),
                decodedBytes: decodedBytes + (nav ? nav.decodedBodySize : 0),
                protocols,
                resources,
                otherResources,
            };
        """,
        "args": [],
    })["value"]
    return {"ready": ready, "perf": perf, "responses": collect_responses(base, sid)}

def collect_responses(base, sid):
    log = wd(base, "POST", f"/session/{sid}/se/log", {"type": "performance"})["value"]
    responses = {}
    statuses = {}
    for row in log:
        event = json.loads(row["message"])["message"]
        params = event["params"]
        if event["method"] == "Network.responseReceivedExtraInfo":
            statuses[params["requestId"]] = params["statusCode"]
        if event["method"] != "Network.responseReceived":
            continue
        response = params["response"]
        path = urlsplit(response["url"]).path
        if path != "/index.html" and not path.startswith("/modules/"):
            continue
        headers = {key.lower(): value for key, value in response["headers"].items()}
        tls = response.get("securityDetails", {})
        responses[path] = {
            "requestId": params["requestId"],
            "status": response["status"],
            "protocol": response["protocol"],
            "encoding": headers.get("content-encoding"),
            "cache_control": headers.get("cache-control"),
            "vary": headers.get("vary"),
            "etag": headers.get("etag"),
            "tls": {key: tls.get(key) for key in
                    ("protocol", "cipher", "keyExchangeGroup", "serverSignatureAlgorithm")},
        }
    for response in responses.values():
        response["wire_status"] = statuses.get(response.pop("requestId"))
    return responses


samples = {}


def run_phase(phase_name, *, base, sid):
    print(f"PHASE_START {phase_name}", flush=True)
    ack = sys.stdin.readline().strip()
    assert ack == f"GO {phase_name}", ack
    t0 = time.monotonic()
    wd(base, "POST", f"/session/{sid}/url", {"url": cfg["url"]})
    metrics = collect_metrics(base, sid)
    metrics["wallMs"] = round((time.monotonic() - t0) * 1000.0, 2)
    samples[phase_name] = metrics
    Path(cfg["out"]).write_text(json.dumps(samples))
    print(f"PHASE_END {phase_name}", flush=True)
    ack2 = sys.stdin.readline().strip()
    assert ack2 == f"STOPPED {phase_name}", ack2

def start_driver():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    proc = subprocess.Popen(
        [cfg["chromedriver"], f"--port={port}"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    base = f"http://127.0.0.1:{port}"
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        try:
            if wd(base, "GET", "/status")["value"].get("ready"):
                return proc, base
        except Exception:
            time.sleep(0.05)
    proc.terminate()
    raise RuntimeError("chromedriver failed to start")

proc, base = start_driver()
try:
    caps = {
        "capabilities": {
            "alwaysMatch": {
                "browserName": "chrome",
                "goog:loggingPrefs": {"performance": "ALL"},
                "goog:chromeOptions": {
                    "binary": cfg["chrome"],
                    "args": cfg["chrome_args"],
                },
            }
        }
    }
    sid = wd(base, "POST", "/session", caps)["value"]["sessionId"]
    try:
        run_phase("cold", base=base, sid=sid)
        run_phase("warm", base=base, sid=sid)
    finally:
        try:
            wd(base, "DELETE", f"/session/{sid}")
        except Exception:
            pass
    # Also measure warm HTTP disk cache across a fresh browser connection (new TLS + H2/H3 handshake).
    sid2 = wd(base, "POST", "/session", caps)["value"]["sessionId"]
    try:
        run_phase("warm_fresh", base=base, sid=sid2)
    finally:
        try:
            wd(base, "DELETE", f"/session/{sid2}")
        except Exception:
            pass
finally:
    proc.terminate()
    proc.wait(timeout=10)
