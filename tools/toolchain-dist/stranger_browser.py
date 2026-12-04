"""Drive the scaffolded Place through its UI using the host's Chrome for Testing pair."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
from selectors import DefaultSelector, EVENT_READ
import subprocess
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import build_opener, ProxyHandler, Request

from release_record import check

PAIR = Path.home() / ".local/share/hirsel-browser/current"
HTTP = build_opener(ProxyHandler({}))


def wait_line(process, pattern, seconds, log):
    """Read startup output up to a matching line without logging its captures."""
    deadline = time.monotonic() + seconds
    pending = b""
    with DefaultSelector() as selector:
        selector.register(process.stdout, EVENT_READ)
        while selector.select(max(0, deadline - time.monotonic())):
            chunk = os.read(process.stdout.fileno(), 65536)
            if not chunk:
                log(pending.decode(errors="replace"))
                raise ValueError(f"{process.args[-1]} exited before reporting readiness")
            lines = (pending + chunk).split(b"\n")
            pending = lines.pop()
            for line in lines:
                line = line.decode(errors="replace").strip()
                if match := pattern.fullmatch(line):
                    return match[1]
                log(line)
            if time.monotonic() >= deadline:
                break
    raise ValueError(f"{process.args[-1]} did not report readiness within {seconds}s")


def webdriver(base, method, path, payload=None):
    data = None if payload is None else json.dumps(payload).encode()
    request = Request(base + path, data=data, method=method, headers={"Content-Type": "application/json"})
    try:
        with HTTP.open(request, timeout=60) as response:
            return json.load(response)["value"]
    except HTTPError as error:
        # WebDriver errors can echo the URL's local sign-in credential.
        raise ValueError(f"WebDriver {method} {path} returned HTTP {error.code}") from None


@contextmanager
def browser():
    driver = PAIR / "chromedriver"
    chrome = PAIR / "chrome"
    versions = [subprocess.check_output([path, "--version"], text=True) for path in (chrome, driver)]
    numbers = [re.search(r"\b[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\b", version) for version in versions]
    check(all(numbers) and numbers[0][0] == numbers[1][0], "Chrome and ChromeDriver versions differ")
    with subprocess.Popen([driver, "--port=0"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
        try:
            port = wait_line(process, re.compile(r"ChromeDriver was started successfully on port ([0-9]+)\."), 15,
                             lambda line: None)
            base = f"http://127.0.0.1:{port}"
            session = webdriver(base, "POST", "/session", {"capabilities": {"alwaysMatch": {
                "browserName": "chrome",
                "goog:chromeOptions": {"binary": str(chrome), "args": ["--headless", "--no-proxy-server"]},
            }}})["sessionId"]

            def call(path, payload):
                return webdriver(base, "POST", f"/session/{session}/{path}", payload)

            try:
                yield call, numbers[0][0]
            finally:
                webdriver(base, "DELETE", f"/session/{session}")
        finally:
            process.terminate()


def wait_dom(call, predicate, expected):
    result = call("execute/async", {"script": """
        const [predicate, expected, done] = arguments;
        const matches = new Function('expected', predicate);
        const observer = new MutationObserver(check);
        const timer = setTimeout(() => finish(false), 20000);
        function finish(ok) {
            observer.disconnect();
            clearTimeout(timer);
            done({ok, status: document.querySelector('#status')?.textContent});
        }
        function check() { if (matches(expected)) finish(true); }
        observer.observe(document.documentElement, {subtree: true, childList: true,
            attributes: true, characterData: true});
        check();
    """, "args": [predicate, expected]})
    check(result["ok"], f"expected {expected!r}; page status was {result['status']!r}")


def walkthrough(url, step, note):
    address = urlsplit(url)
    check(address.scheme == "http" and address.port and address.netloc == f"127.0.0.1:{address.port}"
          and address.path == "/" and not address.query and address.fragment.startswith("dev-token="),
          "hirsel dev did not print a loopback sign-in URL")
    status = "return document.querySelector('#status')?.textContent === expected"
    with browser() as (call, version):
        call("url", {"url": url})
        wait_dom(call, status, "Signed in.")
        step("Chromium sign-in", f"Chrome {version}: Signed in.")
        call("execute/sync", {"script": """
            document.querySelector('#note').value = arguments[0];
            document.querySelector('#edit button').click();
        """, "args": [note]})
        wait_dom(call, status, "Saved note 1.")
        step("Chromium save", "Saved note 1.")
        # Reopening the link from the current page can be a same-document fragment navigation.
        call("url", {"url": "about:blank"})
        call("url", {"url": url})
        wait_dom(call, status, "Signed in.")
        row = f"1. {note} (local)"
        wait_dom(call, "return [...document.querySelectorAll('#notes li')].some(row => row.textContent === expected)",
                 row)
        step("Chromium read", row)
