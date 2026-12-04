"""Validate i9 pair receipts and maintain the nightly admission inventory."""

from datetime import date, datetime, timedelta
from hashlib import sha256
import math
import os
from pathlib import Path
import re
from statistics import median

from lib.atomic import atomic_write_bytes, atomic_write_json
from perf_board import output, wire


PAIR_SCHEMA = "hirsel.perf-i9-pair/1"
METRICS = ("wall", "cycles", "peak_rss")
FAILURES = ("deferred-capacity", "infrastructure", "timeout", "invalid-input")
PAIR_COUNT = 5
QUALIFY_COUNT = 3
LEASE_SECONDS = 20 * 60


def i9_host():
    host = os.environ.get("HIRSEL_I9_HOST", "")
    wire.require(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", host) is not None,
                 "HIRSEL_I9_HOST must name the reserved i9 host by its short hostname")
    return host


def relative_error(before, after):
    return abs(after - before) / min(before, after)


def pair_receipt(path):
    data = path.read_bytes()
    return pair_document(data) | {"raw": data}


def pair_document(raw):
    receipt = wire.decode(raw)
    wire.object_fields(receipt, {"schema", "lease", "base", "head", "mode", "host", "boot", "environment",
                                 "started_at", "restored_at", "order", "released", "arms"})
    wire.require(receipt["schema"] == PAIR_SCHEMA and receipt["host"] == i9_host()
                 and receipt["released"] is True, "pair requires a restored lease on the configured i9 host")
    wire.uuid(receipt["lease"], "pair lease")
    wire.uuid(receipt["boot"], "host boot")
    wire.digest(receipt["environment"], "measurement environment")
    start = datetime.fromisoformat(wire.utc(receipt["started_at"]))
    end = datetime.fromisoformat(wire.utc(receipt["restored_at"]))
    wire.require(0 < (end - start).total_seconds() <= LEASE_SECONDS, "pair exceeds the 20-minute lease")
    for name in ("base", "head"):
        wire.digest(receipt[name], "measurement revision", (40,))
    is_control = receipt["mode"] == "aa"
    wire.require(receipt["mode"] in ("aa", "ab") and (receipt["base"] == receipt["head"]) == is_control,
                 "control arms must use the same commit")
    wire.require(receipt["order"] in (["base", "head"], ["head", "base"]), "invalid pair order")
    wire.object_fields(receipt["arms"], {"base", "head"})
    for name, arm in receipt["arms"].items():
        wire.object_fields(arm, {"kit_sha256", "release_platform", "samples"})
        wire.digest(arm["kit_sha256"], "kit")
        wire.require(arm["release_platform"] == "//tools/buck2:release", "timed arm must use release inputs")
        wire.require(isinstance(arm["samples"], dict) and bool(arm["samples"]), "timed arm has no workload results")
        for row, sample in arm["samples"].items():
            wire.identifier(row)
            wire.object_fields(sample, {"contract", "outcome"}, {"metrics", "reason"})
            wire.digest(sample["contract"], "physical workload contract")
            wire.require(sample["outcome"] in ("ok", "invalid-oracle", "counter-unavailable", "timeout"),
                         "invalid workload outcome")
            if sample["outcome"] != "ok":
                wire.require("metrics" not in sample, "unqualified workload supplied measurements")
                wire.text(sample["reason"], "workload failure")
                continue
            wire.object_fields(sample["metrics"], METRICS)
            for metric, value in sample["metrics"].items():
                wire.require(type(value) in (float, int) and math.isfinite(value) and value > 0
                             and (metric == "wall" or type(value) is int), "invalid physical measurement")
    if is_control:
        wire.require(len({arm["kit_sha256"] for arm in receipt["arms"].values()}) == 1,
                     "control arms must use the same exact kit")
    return receipt | {"receipt_sha256": sha256(raw).hexdigest()}


def windows(files, count, mode):
    pairs = sorted((pair_receipt(path) for path in files), key=lambda pair: wire.utc(pair["started_at"]))
    wire.require(len(pairs) == count and len({pair["lease"] for pair in pairs}) == count
                 and len({pair["receipt_sha256"] for pair in pairs}) == count
                 and all(pair["mode"] == mode for pair in pairs), "missing or repeated independent pair")
    identity = ("host", "environment", "boot", "base", "head")
    wire.require(len({tuple(pair[k] for k in identity) for pair in pairs}) == 1,
                 "physical windows span incompatible revisions or host epochs")
    wire.require(all(wire.utc(a["restored_at"]) <= wire.utc(b["started_at"]) for a, b in zip(pairs, pairs[1:])),
                 "physical windows overlap")
    pins = {tuple(pair["arms"][arm]["kit_sha256"] for arm in ("base", "head")) for pair in pairs}
    wire.require(len(pins) == 1, "an arm changed release inputs between windows")
    if mode == "ab":
        orders = sum(pair["order"][0] == "base" for pair in pairs)
        wire.require(orders in (2, 3) and all(a["order"] != b["order"] for a, b in zip(pairs, pairs[1:])),
                     "nightly pairs must alternate AB and BA")
    return pairs


def paired_samples(windows, row, contract):
    for pair in windows:
        before = pair["arms"]["base"]["samples"].get(row)
        after = pair["arms"]["head"]["samples"].get(row)
        if any(value is None or value["outcome"] != "ok" or value["contract"] != contract
               for value in (before, after)):
            return None
    return [(pair["arms"]["base"]["samples"][row]["metrics"], pair["arms"]["head"]["samples"][row]["metrics"])
            for pair in windows]


def read_json(path, default):
    try:
        return wire.decode(path.read_bytes())
    except FileNotFoundError:
        return default


def retain_pairs(root, pairs):
    for pair in pairs:
        path = root / "pairs" / (pair["receipt_sha256"] + ".json")
        if path.exists():
            wire.require(path.read_bytes() == pair["raw"], "historical pair receipt changed")
        else:
            atomic_write_bytes(path, pair["raw"])


def admit(state, row, max_error, files):
    row = wire.identifier(row)
    wire.require(type(max_error) in (float, int) and math.isfinite(max_error) and 0 < max_error < 1,
                 "invalid admission noise bound")
    pairs = windows(files, QUALIFY_COUNT, "aa")
    sample = pairs[0]["arms"]["base"]["samples"].get(row)
    contract = sample["contract"] if sample else None
    trials = paired_samples(pairs, row, contract)
    wire.require(trials is not None, "control did not produce the same qualified row in all windows")
    spreads = {name: max(relative_error(a[name], b[name]) for a, b in trials) for name in METRICS}
    wire.require(max(spreads.values()) <= max_error, "row exceeds its admission noise bound")
    with output.renderer_lock(state):
        root = state / "nightly"
        path = root / "admission.json"
        admitted = read_json(path, {})
        prior = admitted.get(row)
        if prior:
            history = sorted((root / "nights").glob("*.json"))
            previous = read_json(history[-1], {}) if history else {}
            failed_at = previous.get("failures", {}).get(row, {}).get("latest_at")
            cutoff = max(wire.utc(prior["generation"]), wire.utc(failed_at) if failed_at else "")
            wire.require(wire.utc(pairs[0]["started_at"]) >= cutoff,
                         "requalification needs three new A/A windows after the prior admission and failure")
        retain_pairs(root, pairs)
        admitted[row] = {"contract": contract, "environment": pairs[0]["environment"], "spreads": spreads,
                         "bound": max_error, "controls": [pair["receipt_sha256"] for pair in pairs],
                         "generation": pairs[-1]["restored_at"]}
        atomic_write_json(path, admitted)
    return admitted[row]


def eligibility(root, previous):
    policy = read_json(root / "admission.json", {})
    failures = dict(previous.get("failures", {}))
    for row, rules in policy.items():
        if row in failures and failures[row]["generation"] != rules["generation"]:
            del failures[row]
    eligible = {row: rules for row, rules in policy.items() if failures.get(row, {}).get("count", 0) < 3}
    return eligible, failures


def summarize(state, night, base, head, outcome, files):
    day = date.fromisoformat(night)
    wire.require(night == day.isoformat(), "night must be a UTC calendar date")
    wire.digest(base, "base", (40,))
    wire.digest(head, "head", (40,))
    wire.require(base != head, "nightly comparison requires distinct revisions")
    wire.require(outcome in ("complete", *FAILURES), "invalid nightly outcome")
    pairs = windows(files, PAIR_COUNT, "ab") if outcome == "complete" else [pair_receipt(path) for path in files]
    wire.require(all((pair["base"], pair["head"]) == (base, head) and pair["started_at"][:10] == night
                     and pair["restored_at"][:10] == night for pair in pairs), "foreign nightly pair")
    wire.require(len({pair["lease"] for pair in pairs}) == len(pairs) <= PAIR_COUNT, "invalid nightly lease set")
    with output.renderer_lock(state):
        root = state / "nightly"
        archive = root / "nights"
        history = sorted(archive.glob("*.json"))
        destination = archive / f"{night}.json"
        evidence = [pair["receipt_sha256"] for pair in pairs]
        if destination.exists():
            prior = read_json(destination, {})
            wire.require((prior["base"], prior["head"], prior["outcome"], prior["pairs"]) ==
                         (base, head, outcome, evidence), "night already has a different result")
            if destination == history[-1]:
                atomic_write_json(root / "latest.json", prior)
            return prior
        wire.require(not history or destination > history[-1], "nightly results require chronological order")
        previous = read_json(history[-1], {}) if history else {}
        eligible, failed = eligibility(root, previous)
        reading, suspects = {}, {}
        evicted = []
        if outcome == "complete":
            for row, rules in eligible.items():
                trials = paired_samples(pairs, row, rules["contract"]) if pairs[0]["environment"] == rules["environment"] else None
                if trials is None:
                    streak = failed.get(row, {}).get("count", 0) + 1
                    failed[row] = {"count": streak, "generation": rules["generation"],
                                   "latest_at": pairs[-1]["restored_at"]}
                    if streak == 3:
                        evicted.append(row)
                    continue
                failed.pop(row, None)
                ratios = {name: [math.log(b[name]) - math.log(a[name]) for a, b in trials] for name in METRICS}
                reading[row] = {name: median(values) for name, values in ratios.items()}
                for name, values in ratios.items():
                    bound = math.log1p(max(rules["bound"], 2 * rules["spreads"][name]))
                    if all(value > bound for value in values):
                        suspects[f"{row}/{name}"] = median(values)
        week = archive / f"{(day - timedelta(days=7)).isoformat()}.json"
        old = read_json(week, {})
        result = {"night": night, "base": base, "head": head, "outcome": outcome, "pairs": evidence,
                  "admitted": len(eligible) - len(evicted), "measured": len(reading), "admitted_week_ago": old.get("admitted"),
                  "failures": failed, "evicted": evicted, "log_ratios": reading,
                  "suspects": dict(sorted(suspects.items(), key=lambda item: (-item[1], item[0]))[:3])}
        retain_pairs(root, pairs)
        atomic_write_json(destination, result)
        atomic_write_json(root / "latest.json", result)
        return result
