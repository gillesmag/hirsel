"""Validate the controller catalog and bind measurements to its booked contract."""

from hashlib import sha256
from pathlib import Path, PurePosixPath
from urllib.parse import urlsplit

from perf_board import wire
from perf_board.wire import require


def mapping(value, name):
    require(isinstance(value, dict) and bool(value), f"empty or invalid {name}")
    for key in value:
        wire.identifier(key)
    return value


def _gate(gate):
    wire.object_fields(gate, set(), {"percent", "increase", "minimum", "maximum", "guard_b"})
    require(bool(gate), "empty metric gate")
    for key, value in gate.items():
        if key == "guard_b":
            wire.identifier(value)
        else:
            wire.number(value, key)


def _row(row):
    wire.object_fields(row, {"contract", "engines", "metrics", "rounds"},
                       {"hosts", "failures", "comparison_pins", "receipt_identity", "required_peers", "seed_samples"})
    wire.digest(row["contract"], "contract")
    require(wire.count(row["rounds"], "rounds") > 0, "catalog rounds must be positive")
    wire.count(row.get("failures", 0), "allowed failures")
    require(wire.count(row.get("seed_samples", 1), "seed samples") > 0, "seed samples must be positive")
    engines = mapping(row["engines"], "engines")
    for pins in engines.values():
        require(isinstance(pins, dict), "expected engine pin map")
        for name, pin in pins.items():
            wire.identifier(name)
            if pin is not None:
                wire.digest(pin, name, (40, 64))
    for name, metric in mapping(row["metrics"], "metrics").items():
        wire.object_fields(metric, {"unit", "direction", "aggregation", "integer", "zero"}, {"gate", "trend"})
        wire.text(metric["unit"], "unit")
        wire.text(metric["aggregation"], "aggregation")
        require(metric["direction"] in ("cost", "rate"), f"invalid direction for {name}")
        for flag in ("integer", "zero", "trend"):
            require(type(metric.get(flag, False)) is bool, f"invalid {flag} for {name}")
        if "gate" in metric:
            _gate(metric["gate"])
    for name, metric in row["metrics"].items():
        guard = metric.get("gate", {}).get("guard_b")
        require(guard is None or (guard != name and guard in row["metrics"] and "percent" in metric["gate"]),
                "Guard B requires a distinct cycles metric and an instruction threshold")
    require(type(row.get("receipt_identity", False)) is bool, "invalid receipt_identity policy")
    for name in ("comparison_pins", "required_peers"):
        values = row.get(name, [])
        require(isinstance(values, list), f"invalid {name}")
        for value in values:
            wire.identifier(value)
        require(len(set(values)) == len(values), f"duplicate {name}")
    require(set(row.get("required_peers", [])) <= engines.keys() - {"hirsel"}, "unknown required peer")
    if "comparison_pins" in row:
        require("hirsel" in engines and set(row["comparison_pins"]) <= engines["hirsel"].keys(),
                "unknown Hirsel comparison pin")


def _hosts(selected, available):
    require(isinstance(selected, list) and bool(selected), "expected booked host classes")
    for host in selected:
        require(wire.identifier(host) in available, f"unknown host class {host}")
    require(len(set(selected)) == len(selected), "duplicate host class")


class Catalog:
    def __init__(self, document):
        wire.object_fields(document, {"hosts", "suites"}, {"evidence_prefixes"})
        self.raw = wire.canonical(document)
        self.revision = sha256(self.raw).hexdigest()
        self.document = wire.decode(self.raw)
        self.hosts = mapping(self.document["hosts"], "hosts")
        for name, host in self.hosts.items():
            wire.host_fields(host, partial=True)
            require(host.get("class", name) == name, "invalid host class")
        self.suites = mapping(self.document["suites"], "suites")
        for suite in self.suites.values():
            wire.object_fields(suite, {"owner", "shards"})
            wire.text(suite["owner"], "owner")
            for shard in mapping(suite["shards"], "shards").values():
                require(isinstance(shard, dict) and shard.get("kind") in ("perf", "check"),
                        "expected a perf or check shard kind")
                if shard["kind"] == "check":
                    wire.object_fields(shard, {"kind", "hosts", "subjects"})
                    subjects = shard["subjects"]
                    require(isinstance(subjects, list) and bool(subjects), "invalid check subjects")
                    for subject in subjects:
                        wire.text(subject, "check subject")
                    require(len(set(subjects)) == len(subjects), "duplicate check subject")
                    _hosts(shard["hosts"], self.hosts)
                    continue
                wire.object_fields(shard, {"kind", "hosts", "rows"})
                _hosts(shard["hosts"], self.hosts)
                for row in mapping(shard["rows"], "rows").values():
                    _row(row)
                    if "hosts" in row:
                        _hosts(row["hosts"], shard["hosts"])
        self.evidence_prefixes = self.document.get("evidence_prefixes", [])
        require(isinstance(self.evidence_prefixes, list), "invalid evidence URL allowlist")
        for prefix in self.evidence_prefixes:
            self._url(prefix)
            require(prefix.endswith("/"), "evidence URL prefix must end with /")

    @classmethod
    def load(cls, path):
        return cls(wire.decode(Path(path).read_bytes()))

    def shard(self, suite, shard):
        require(suite in self.suites and shard in self.suites[suite]["shards"], "unknown suite or shard")
        return self.suites[suite]["shards"][shard]

    def validate_event_kind(self, event):
        shard = self.shard(event["suite"], event["shard"])
        if shard["kind"] == "check":
            require(event["kind"] == "check", "check shard accepts only check events")
            require(event["subject"] in shard["subjects"], "check subject is not declared by the shard")
        else:
            require(event["kind"] != "check", "perf shard refuses check events")
        return shard

    @staticmethod
    def _url(value):
        parsed = urlsplit(wire.text(value, "evidence URL"))
        require(parsed.scheme == "https" and parsed.hostname and not any(
            (parsed.username, parsed.password, parsed.query, parsed.fragment, "\\" in value, "%" in value)
        ) and all(part not in (".", "..") for part in parsed.path.split("/")), "invalid evidence URL")

    def evidence(self, value):
        if "://" in value:
            self._url(value)
            require(any(value.startswith(prefix) for prefix in self.evidence_prefixes), "evidence URL not allowlisted")
        else:
            path = PurePosixPath(value)
            require(path.parts and not path.is_absolute() and "\\" not in value
                    and all(part not in {"", ".", ".."} for part in value.split("/")), "invalid evidence path")

    def validate_sample(self, ticket, sample):
        shard = self.shard(ticket["suite"], ticket["shard"])
        require(shard["kind"] == "perf", "check shard cannot publish measurements")
        row = shard["rows"].get(sample["row"])
        require(row is not None, f"unknown row {sample['row']}")
        require(row["contract"] == sample["contract"], "row contract differs from catalog")
        engine = sample["engine"]
        require(engine in row["engines"], f"unknown engine {engine}")
        host = sample["host"]
        host_class = ticket["host_class"]
        require(host_class == host["class"] and host_class in row.get("hosts", shard["hosts"])
                and (ticket["host_id"] is None or ticket["host_id"] == host["id"])
                and all(host[key] == value for key, value in self.hosts[host_class].items()),
                "sample differs from booked host")
        require(ticket["cohort"] == sample["cohort"], "sample differs from booked cohort")
        self.evidence(sample["evidence"])
        if sample["status"] != "ok":
            return
        require(sample["rounds"] == row["rounds"], "wrong completed rounds")
        require(sample["failures"] <= row.get("failures", 0), "failed operations exceed contract")
        for key, wanted in row["engines"][engine].items():
            require(key in sample["pins"] and (wanted is None or sample["pins"][key] == wanted), f"wrong {key} pin")
        require(sample["metrics"] and sample["metrics"].keys() <= row["metrics"].keys(),
                "wrong metric IDs for row")
        for name, actual in sample["metrics"].items():
            metric = row["metrics"][name]
            require(actual["unit"] == metric["unit"], f"wrong unit for {name}")
            if metric["integer"]:
                wire.count(actual["value"], name)
            require(metric["zero"] or actual["value"] > 0, f"zero is not valid for {name}")
