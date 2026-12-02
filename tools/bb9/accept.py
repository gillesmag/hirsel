#!/usr/bin/env python3
"""Check one BB-9 cell against a producer fixture on disposable Ubuntu 24.04 hosts."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import time
from urllib.parse import urlparse

from observe import TARGETS


PLACEMENT_HOLDS = ("capacity", "missing-kek", "stale-order", "bucket-unreachable", "replica-health")
CELLS = {
    "install": ("bad-artifact", "missing-management", "first", "repeat", "local-operator",
                "stop", "reboot", "upgrade"),
    "join": ("before", "join", "replay", "expired"),
    "placement": ("before", "deploy", "retry", "denied", *PLACEMENT_HOLDS, "move"),
    "secrets": ("sealed", "restart", "wrong-host", "recover", "rotate", "old-generation"),
    "edge": ("issued", "denied", "wrong-kek", "renewed", "recovered"),
    "public-registry": ("install",),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def object_from(data):
    value = json.loads(data)
    require(isinstance(value, dict), "expected a JSON object")
    return value


def command(*args):
    return subprocess.check_output(args, stdin=subprocess.DEVNULL, text=True).strip()


def guest_facts(host, arch, probe):
    # Ship only the observer source, without uploading a checkout or environment.
    observer = Path(__file__).with_name("observe.py")
    privilege = ["sudo", "-n"] if probe == "service" else []
    with observer.open("rb") as source:
        result = subprocess.run(["ssh", "-o", "BatchMode=yes", "--", host, *privilege,
                                 "python3", "-", probe, arch],
                                stdin=source, stdout=subprocess.PIPE, check=True)
    return object_from(result.stdout)


def check_release(row):
    require(re.fullmatch(r"[0-9a-f]{64}", row["artifact_sha256"])
            and re.fullmatch(r"[0-9a-f]{64}", row["installed_sha256"])
            and row["verified_digest"] == row["artifact_sha256"],
            "signed artifact and installed executable need recorded digests")


def identity(row, *fields):
    require(all(isinstance(row[field], str) and row[field] for field in fields),
            f"missing observed identity in {', '.join(fields)}")


def install(rows):
    bad, missing, first, repeat, operator, stop, reboot, upgrade = rows
    for case in (bad, missing):
        require(case["exit"] != 0 and not case["serving"] and case["operation"] and case["diagnostic"],
                "invalid installer input must refuse before service exposure with an actionable diagnostic")
    require(bad["operation"] in ("signature", "digest", "payload")
            and missing["operation"] in ("clone3", "cgroup", "systemd", "apparmor"),
            "refusals must identify artifact or host preflight")
    for row in (first, repeat, reboot, upgrade):
        check_release(row)
        identity(row, "boot_id", "catalog_id", "host_key", "store_id", "head")
        require(row["uid"] > 0 and row["caps_effective"] == "0000000000000000"
                and row["caps_ambient"] == "0000000000000000"
                and row["delegate"] and row["private_operator"]
                and 0 < row["memory_max"] and 0 < row["pids_max"]
                and row["service"] == "hirsel.service" and row["ready"],
                "installer must produce a bounded, delegated and unprivileged service")
        systemd = row["socket_inodes"]
        require(set(systemd) == {"tcp/80", "tcp/443", "udp/443"}
                and all(type(inode) is int and inode > 0 for inode in systemd.values())
                and len(set(systemd.values())) == 3 and systemd == row["launcher_inodes"],
                "launcher must inherit the three distinct systemd listener identities")
        require(row["catalog_id"] == first["catalog_id"] and row["host_key"] == first["host_key"]
                and row["store_id"] == first["store_id"] and row["head"] == first["head"],
                "install, reboot and upgrade must preserve host and Store identity and head")
    require(first["boot_id"] == repeat["boot_id"] and first["boot_id"] != reboot["boot_id"]
            and reboot["boot_id"] == upgrade["boot_id"] and first["socket_inodes"] == repeat["socket_inodes"]
            and reboot["socket_inodes"] == upgrade["socket_inodes"],
            "expected one real reboot and listener preservation across same-boot activation")
    require(first["artifact_sha256"] == repeat["artifact_sha256"] == reboot["artifact_sha256"]
            and upgrade["artifact_sha256"] != reboot["artifact_sha256"]
            and upgrade["installed_sha256"] != reboot["installed_sha256"]
            and upgrade["submitted_requests"] and len(set(upgrade["submitted_requests"]))
                == len(upgrade["submitted_requests"])
            and set(upgrade["requests"]) == set(upgrade["submitted_requests"])
            and set(upgrade["requests"].values()) <= {"completed", "retriable", "deadline"}
            and "completed" in upgrade["requests"].values(),
            "upgrade must activate the new executable and account for live requests")
    require(operator["owner_exit"] == 0 and operator["other_uid_exit"] != 0
            and not operator["other_uid_operation_committed"], "operator socket crossed the UID boundary")
    require(stop["descendants_before"] and not stop["descendants_after"]
            and not (set(stop["descendants_before"]) & set(stop["live_pids_after"])),
            "stopping the managed service left a descendant alive")


def join(rows):
    before, joined, replay, expired = rows
    old, new = before["roster"], joined["roster"]
    require(len(old) == 1 and len(new) == 2, "join must grow a Fleet of one to two")
    identity(before, "fleet")
    for node in new:
        identity(node, "catalog_id", "host_key", "incarnation")
    require(joined["exit"] == 0 and all(node in new for node in old)
            and len({node["catalog_id"] for node in new}) == 2
            and len({node["node_id"] for node in new}) == 2
            and all(node["incarnation"] for node in new)
            and joined["fleet"] == before["fleet"] and joined["host_key"] != old[0]["host_key"]
            and any(node["host_key"] == joined["host_key"] and node["node_id"] > old[0]["node_id"]
                    for node in new), "join must allocate a distinct node for the joining host key")
    for case, reason in ((replay, "replay"), (expired, "expired")):
        require(case["exit"] != 0 and case["reason"] == reason
                and case["fleet"] == joined["fleet"] and case["roster"] == new,
                f"{reason} must refuse without changing the roster")


def placement(rows):
    before, deploy, retry, denied, *holds, move = rows
    receipt = deploy["receipt"]
    identity(before, "controller_key")
    identity(deploy, "store_id", "origin")
    require(deploy["exit"] == retry["exit"] == 0 and receipt == retry["receipt"]
            and receipt["request_id"] and receipt["order"]["kind"] == "Assign"
            and deploy["verified_signer"] == before["controller_key"]
            and deploy["signed_orders"] == retry["signed_orders"] == [receipt["order"]]
            and receipt["order"]["node"] in before["eligible_nodes"],
            "authorized deploy and replay must yield one durable signed assignment to an eligible node")
    for case, reason in zip((denied, *holds), ("authority", *PLACEMENT_HOLDS), strict=True):
        require(case["exit"] != 0 and case["reason"] == reason
                and case["assignment"] == receipt["order"] and case["signed_orders"] == [],
                f"{reason} refusal must not commit an order")
    require(move["verified_signer"] == before["controller_key"] and move["order"]["kind"] == "Move"
            and move["order"]["node"] != receipt["order"]["node"]
            and move["store_id"] == deploy["store_id"] and move["origin"] == deploy["origin"]
            and move["reopened_head"] == move["acknowledged_head"]
            and move["acknowledged_head"] > deploy["head"],
            "move must preserve the acknowledged Store lineage on the destination")
    attempts = move["overlapping_writes"]
    require(len(attempts) >= 2 and {attempt["node"] for attempt in attempts}
            == {receipt["order"]["node"], move["order"]["node"]}
            and sum(attempt["result"] == "acknowledged" for attempt in attempts) == 1
            and all(attempt["result"] in ("acknowledged", "fenced") for attempt in attempts),
            "overlapping writes must have one writer and fence the other")
    acked = move["acknowledged_rows"]
    require(len(acked) >= 3 and acked == move["reopened_rows"]
            and len(set(acked)) == len(acked), "reopened Store must contain every acknowledged write in order")


def secrets(rows):
    sealed, restart, wrong_host, recover, rotate, old = rows
    for row in rows:
        require(not row["plaintext_locations"], "plaintext leaked outside the granted right")
    identity(sealed, "host", "proof", "blob")
    identity(recover, "blob")
    identity(rotate, "proof")
    require(sealed["seal_mode"] in ("host", "tpm2") and sealed["generation"] > 0
            and sealed["host"] == restart["host"] and sealed["proof"] == restart["proof"]
            and sealed["generation"] == restart["generation"], "sealed right did not survive reboot")
    require(wrong_host["host"] != sealed["host"] and wrong_host["exit"] != 0
            and wrong_host["refusal"] == "wrong-host" and wrong_host["blob"] == sealed["blob"]
            and wrong_host["proof"] is None, "copied ciphertext opened under the wrong host key")
    require(recover["host"] == wrong_host["host"] and recover["proof"] == sealed["proof"]
            and recover["blob"] != sealed["blob"] and recover["without_recovery_exit"] != 0,
            "recovery must require the recovery recipient and re-seal for the replacement host")
    require(rotate["host"] == recover["host"] and rotate["generation"] > recover["generation"]
            and rotate["proof"] != recover["proof"] and old["generation"] == recover["generation"]
            and old["exit"] != 0 and old["proof"] is None and old["refusal"] == "retired-generation",
            "rotation must switch to the new generation and retire the previous one")


def edge(rows):
    issued, denied, wrong, renewed, recovered = rows
    challenges = issued["challenges"]
    require(set(challenges) == {"http-01", "tls-alpn-01", "dns-01"}
            and all(result["chain_verified"] and result["identifier"] and result["cleaned"]
                    for result in challenges.values())
            and challenges["dns-01"]["identifier"].startswith("*."),
            "ACME staging must verify each challenge, wildcard identity and challenge cleanup")
    for case, reason in ((denied, "consent"), (wrong, "kek")):
        require(case["exit"] != 0 and case["reason"] == reason and case["serial"] == issued["serial"],
                f"failed {reason} must preserve the last proven certificate")
    require(renewed["serial"] != issued["serial"] and renewed["session_before"] == renewed["session_after"]
            and renewed["stream_before"] and renewed["stream_after"] and recovered["chain_verified"]
            and recovered["issuer_restarted"] and recovered["ingress_restarted"]
            and recovered["serial"] == renewed["serial"],
            "renewal must preserve an open stream and survive issuer and ingress restart")
    for scenario, status in (("rate", 429), ("concurrency", 503), ("body", 413), ("timeout", 408)):
        results = recovered["limits"][scenario]
        require(results == dict.fromkeys(("1.1", "2", "3"), status),
                f"expected equivalent client refusal for {scenario} over H1/H2/H3")
    require(recovered["no_store"] and recovered["stripped_cookie"] and recovered["canonical_path_refused"]
            and recovered["untrusted_forwarded_address_ignored"] and recovered["fallback_preserved"],
            "authenticated caching, cookie and canonical-path policy did not hold")


def registry(rows):
    row, = rows
    require(row["origin"] == "https://pkg.hirsel.ai" and row["content_version"] == 5
            and row["empty_store"] and row["frozen_check_exit"] == 0
            and row["version"] == row["expected_version"]
            and row["root"] == row["expected_root"] and re.fullmatch(r"sha256:[0-9a-f]{64}", row["root"]),
            "public install must resolve the qualified v5 package and verify its pinned root")


CHECKS = {"install": install, "join": join, "placement": placement,
          "secrets": secrets, "edge": edge, "public-registry": registry}


def probe_http(curl, url, output):
    results = {}
    for flag, version in (("--http1.1", "1.1"), ("--http2", "2"), ("--http3-only", "3")):
        body = output / f"http-{version}.body"
        headers = output / f"http-{version}.headers"
        observed = command(curl, "--disable", flag, "--fail", "--silent", "--show-error",
                           "--proto", "=https", "--noproxy", "*", "--max-time", "15",
                           "--dump-header", str(headers), "--output", str(body), "--write-out",
                           "%{http_version} %{http_code}", url)
        require(observed == f"{version} 200", f"{url} did not serve HTTP/{version} 200")
        require(re.search(r"(?im)^alt-svc:.*\bh3=", headers.read_text()),
                f"HTTP/{version} response did not advertise H3")
        results[version] = hashlib.sha256(body.read_bytes()).hexdigest()
    require(len(set(results.values())) == 1, "HTTP versions served different asset bytes")
    return results["3"]


def read_probe(driver, cell, step, hosts, output):
    start = time.monotonic()
    result = subprocess.run([driver, cell, step, *hosts], stdin=subprocess.DEVNULL, capture_output=True)
    (output / f"{step}.json").write_bytes(result.stdout)
    (output / f"{step}.stderr").write_bytes(result.stderr)
    with (output / "steps.tsv").open("a") as summary:
        print(f"{step}\t{time.monotonic() - start:.3f}\t{result.returncode}", file=summary)
    require(result.returncode == 0, f"{step}: producer probe exited {result.returncode}")
    return object_from(result.stdout)


def live_evidence(args):
    evidence = {}
    for step in CELLS[args.cell]:
        row = read_probe(args.driver.resolve(), args.cell, step, args.hosts, args.output)
        if args.cell == "install" and step in ("first", "repeat", "reboot", "upgrade"):
            row.update(guest_facts(args.hosts[0], args.arch, "service"))
        evidence[step] = row
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cell", choices=CELLS)
    parser.add_argument("--arch", choices=TARGETS, required=True)
    parser.add_argument("--output", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--driver", type=Path, help="executable probes for the selected producer cell")
    mode.add_argument("--fixture", type=Path, help="validate a JSON fixture or captured evidence offline")
    parser.add_argument("--host", dest="hosts", action="append", default=[], metavar="SSH_TARGET",
                        help="disposable guest with a trusted SSH host key; use twice for multi-host cells")
    parser.add_argument("--curl", default="curl", help="independent HTTP client with H3 support")
    parser.add_argument("--registry-qualified", action="store_true", help="confirm v5 and 5198r passed")
    args = parser.parse_args()
    required_hosts = 2 if args.cell in ("join", "placement", "secrets") else 1
    if args.driver and (len(args.hosts) != required_hosts or len(set(args.hosts)) != required_hosts):
        parser.error(f"{args.cell} requires {required_hosts} distinct --host arguments")
    if args.driver and args.cell == "public-registry" and not args.registry_qualified:
        parser.error("public-registry requires --registry-qualified")
    try:
        args.output.mkdir(mode=0o700)
        run = {"cell": args.cell, "arch": args.arch, "mode": "fixture" if args.fixture else "host"}
        if args.driver:
            run["hosts"] = {host: guest_facts(host, args.arch, "host") for host in args.hosts}
            boots = {host["boot_id"] for host in run["hosts"].values()}
            require(len(boots) == required_hosts, "SSH targets resolved to the same guest boot")
        (args.output / "run.json").write_text(json.dumps(run, indent=2) + "\n")
        if args.fixture:
            evidence = object_from(args.fixture.read_bytes())[args.cell]
        else:
            evidence = live_evidence(args)
        require(set(evidence) == set(CELLS[args.cell]), "missing or unexpected observations")
        (args.output / "evidence.json").write_text(json.dumps({args.cell: evidence}, indent=2) + "\n")
        rows = [evidence[step] for step in CELLS[args.cell]]
        CHECKS[args.cell](rows)
        if args.driver and args.cell == "edge":
            edge_result = rows[-1]
            for label in ("request", "asset"):
                url = edge_result[f"{label}_url"]
                require(urlparse(url).scheme == "https" and urlparse(url).hostname, "expected an HTTPS URL")
                destination = args.output / label
                destination.mkdir()
                require(probe_http(args.curl, url, destination) == edge_result[f"{label}_sha256"],
                        f"{label} bytes differed from the fixture")
        print(f"{args.cell} {args.arch}: PASS ({run['mode']})")
        return 0
    except (OSError, ValueError, KeyError, TypeError, IndexError, subprocess.CalledProcessError) as error:
        print(f"BB-9 {args.cell}: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
