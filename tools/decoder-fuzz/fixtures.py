#!/usr/bin/env python3
"""Project reviewed v1 inputs for an ordinary decoder law."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import struct

ROOT = Path(__file__).resolve().parent.parent.parent
CORPUS = ROOT / "core/tests/decoder-corpus"
FORMAT21 = ROOT / "core/programs/store/corpus/format-21"
FORMAT21_SOURCE = ROOT / "core/programs/store/store_corpus_format21.hirsel"


def unique(pairs):
    values = dict(pairs)
    if len(values) != len(pairs):
        raise ValueError("duplicate JSON key")
    return values


def keys(value, *names):
    if not isinstance(value, dict) or set(value) != set(names):
        raise ValueError(f"expected fields {', '.join(names)}")


def number(value, low, high):
    if type(value) is not int or not low <= value <= high:
        raise ValueError(f"expected integer in {low}..{high}, got {value!r}")
    return value


def frozen_input(reference):
    keys(reference, "path")
    path = reference["path"]
    if not re.fullmatch(r"directory/(?:MANIFEST\.[ab]|p-[1-9][0-9]*)", path):
        raise ValueError(f"invalid Format 21 reference {path!r}")
    raw = (FORMAT21 / path).read_bytes()
    name = Path(path).name
    directory = FORMAT21_SOURCE.read_text().split("fn corpus_bucket_objects()", 1)[0]
    match = re.search(rf'string\.from\("{re.escape(name)}"\),\s+corpus_decode_b64\(\s*b"([A-Za-z0-9+/=]+)",\s*\)',
                      directory)
    if match is None or base64.b64decode(match[1], validate=True) != raw:
        raise ValueError(f"embedded Format 21 corpus differs from {path}")
    return raw


def select(path, target, law):
    bundle = json.loads(path.read_bytes(), object_pairs_hook=unique)
    version = bundle.get("schema_version")
    if type(version) is not int or version != 1:
        raise ValueError(f"unsupported reviewed schema version {version!r}")
    keys(bundle, "schema_version", "objects", "cases")
    objects = bundle["objects"]
    for digest, encoded in objects.items():
        if target == "store-format21" and isinstance(encoded, dict):
            raw = frozen_input(encoded)
        else:
            raw = bytes.fromhex(encoded)
            if raw.hex() != encoded:
                raise ValueError(f"noncanonical reviewed object {digest}")
        if hashlib.sha256(raw).hexdigest() != digest:
            raise ValueError(f"invalid reviewed object {digest}")
    selected = []
    previous = ""
    used = set()
    for case in bundle["cases"]:
        keys(case, "id", "target", "law", "input_kind", "generator_version", "digest",
             "limits", "setup", "oracle", "expected", "schedules")
        case_id = case["id"]
        if not isinstance(case_id, str) or case_id <= previous:
            raise ValueError(f"duplicate, empty or unsorted case ID {case_id!r}")
        previous = case_id
        version = case["generator_version"]
        if type(version) is not int or version != 1:
            raise ValueError(f"{case_id}: stale generator version {version!r}")
        if case["digest"] not in objects:
            raise ValueError(f"{case_id}: missing reviewed object")
        used.add(case["digest"])
        keys(case["oracle"], "name", "version")
        if (not all(isinstance(case[k], str) and case[k] for k in ("target", "law", "input_kind"))
                or not all(isinstance(case[k], dict) for k in ("limits", "setup", "expected"))
                or not isinstance(case["schedules"], list) or not case["schedules"]
                or not isinstance(case["oracle"]["name"], str) or not case["oracle"]["name"]):
            raise ValueError(f"{case_id}: invalid reviewed case")
        number(case["oracle"]["version"], 1, 2**32 - 1)
        if (case["target"], case["law"]) == (target, law):
            selected.append(case)
    if used != objects.keys():
        raise ValueError("unreferenced reviewed object")
    if not selected:
        raise ValueError(f"no reviewed cases for {target}/{law}")
    return dict(schema_version=1, cases=selected,
                objects={key: objects[key] for key in sorted({c["digest"] for c in selected})})


def partition(schedule, size):
    if set(schedule) == {"ends"}:
        ends = schedule["ends"]
        if not isinstance(ends, list) or not ends or ends[-1] != size:
            raise ValueError("partition must cover input")
        for end in ends:
            number(end, 0, size)
        if ends != sorted(ends):
            raise ValueError("partition ends are out of order")
        return ends
    keys(schedule, "seed", "max_chunk")
    state = number(schedule["seed"], 0, 2**32 - 1)
    width = number(schedule["max_chunk"], 1, max(size, 1))
    ends = [0]
    while ends[-1] < size:
        state = (1664525 * state + 1013904223) & 0xffffffff
        ends.append(min(size, ends[-1] + 1 + state % width))
    return ends


def literal(raw):
    return 'b"' + ''.join(f'\\x{byte:02x}' for byte in raw) + '"'


def http_body(case, raw):
    keys(case["limits"], "head_bytes")
    number(case["limits"]["head_bytes"], 32768, 32768)
    if (case["input_kind"] != "request-head" or case["setup"] != {"parser": "request"}
            or case["oracle"] != {"name": "http1-request-head", "version": 1}):
        raise ValueError("wrong HTTP input kind, setup or oracle")
    expected = case["expected"]
    keys(expected, "status", "consumed", "end", "method", "target", "version", "fields")
    status = expected["status"]
    if status not in ("Complete", "Partial", "Bad", "TooLarge"):
        raise ValueError("unknown HTTP progress")
    end = number(expected["end"], 0, len(raw))
    consumed = number(expected["consumed"], 0, len(raw))
    fields = expected["fields"]
    if not isinstance(fields, list) or any(not isinstance(f, list) or len(f) != 2 for f in fields):
        raise ValueError("expected HTTP field pairs")
    lines = ['fn reviewed_input() -> bool {', f'    let raw = {literal(raw)}',
             '    let mut names: List[Bytes] = list.new()', '    let mut values: List[Bytes] = list.new()']
    for name, value in fields:
        lines.append(f'    list.push(mut names, {literal(name.encode())})')
        lines.append(f'    list.push(mut values, {literal(value.encode())})')
    def option(key):
        value = expected[key]
        return f'Some({literal(value.encode())})' if value is not None else 'None'
    version = expected["version"]
    version = 'None' if version is None else f'Some({number(version, 0, 1)}u8)'
    lines += [f'    if !request_case(raw, {status}, {end}, {option("method")}, {option("target")}, {version}, names, values) {{',
              '        return false', '    }']
    for index, schedule in enumerate(case["schedules"]):
        ends = partition(schedule, len(raw))
        lines.append(f'    let mut ends_{index}: List[u64] = list.new()')
        lines.extend(f'    list.push(mut ends_{index}, {n})' for n in ends)
        lines += [f'    if !reviewed_fragmentation(raw, ends_{index}, {status}, {end}, {consumed}) {{',
                  '        return false', '    }']
    return '\n'.join(lines + ['    true', '}', ''])


# The native cohorts whose owner law reads a test-only projection of its bundle:
# one constant in the owner source, a row per case. A `repository` cohort's owner
# source is in that repository, whose CI checks it through
# hirsel-fixtures. `classes` are the law's
# result classes by exit digit; `selectors` name a cohort's surfaces by the byte
# that selects one. `streaming` cohorts take each schedule as a partition and
# record the partial steps it witnesses.
NATIVE = {
    "json": {
        "law": "reviewed_json", "input_kind": "json-text", "oracle": "python-json",
        "source": "core/std/tests/json.hirsel", "constant": "REVIEWED_JSON",
        "classes": ("accepted", "syntax", "not-finite", "depth", "utf8", "other"),
    },
    "jwt": {
        "law": "reviewed_jwt", "input_kind": "compact-jws", "oracle": "python-hmac-rfc7515",
        "source": "core/std/tests/jwt.hirsel", "constant": "REVIEWED_JWT",
        "classes": ("accepted", "malformed", "unsupported", "key", "bad-signature", "expired", "not-yet-valid",
                    "mismatch", "not-text"),
    },
    "quic-tls": {
        "law": "reviewed_crypto_stream", "input_kind": "crypto-stream", "oracle": "python-rfc8446-client-hello",
        "repository": "quic", "source": "initial_laws.hirsel", "constant": "REVIEWED_QUIC_TLS", "streaming": True,
        "bound": ("space.hirsel", "CRYPTO_LIMIT"),
        "classes": ("accepted", "partial", "tls-alert", "crypto-buffer", "other-message"),
    },
    "qpack": {
        "law": "reviewed_qpack", "input_kind": "qpack-wire", "oracle": "python-rfc9204-static",
        "repository": "realtime", "source": "webtransport/laws.hirsel", "constant": "REVIEWED_QPACK", "streaming": True,
        "classes": ("accepted", "partial", "decompression", "encoder-stream", "decoder-stream", "too-large",
                    "surface"),
        "selectors": ("section:4096", "decoder-stream", "encoder-stream", "section:64"),
    },
    "moq-wire": {
        "law": "reviewed_moq_wire", "input_kind": "moq-stream", "oracle": "moqt-23-stream-framing",
        "repository": "realtime", "source": "moq/totality_laws.hirsel", "constant": "REVIEWED_MOQ_WIRE",
        "classes": ("accepted", "truncated", "invalid-stream-header", "field-length-exceeded"),
        "limits": {"input_bytes": 64, "object_bytes": 16},
    },
    "rtp-wire": {
        "law": "reviewed_rtp_wire", "input_kind": "rtp-rtcp-datagram", "oracle": "rfc3550-rfc8285-wire",
        "repository": "realtime", "source": "rtp/wire_laws.hirsel", "constant": "REVIEWED_RTP_WIRE",
        "classes": ("accepted", "extension", "padding", "length"),
        "selectors": ("rtp", "rtcp"), "limits": {"input_bytes": 64},
    },
    "dtls-record": {
        "law": "reviewed_dtls_record", "input_kind": "dtls-datagram", "oracle": "rfc6347-record-framing",
        "repository": "realtime", "source": "dtls/laws.hirsel", "constant": "REVIEWED_DTLS_RECORD",
        "classes": ("accepted", "discarded-malformed"),
        "selectors": ("fixed", "before-server-hello"), "limits": {"input_bytes": 64},
    },
    "store-format21": {
        "law": "reviewed_store_format21", "input_kind": "format21-wire", "oracle": "store-format21-wire-spec",
        "source": "core/programs/store/store_format14_laws.hirsel", "constant": "REVIEWED_STORE_FORMAT21",
        "classes": ("accepted", "truncated", "malformed"),
        "selectors": ("manifest", "pack-row", "direct-op", "page-index", "blob-index"),
        "limits": {"input_bytes": 1024},
    },
}


def selector(stem, case):
    """The byte that selects a case's surface: 0 for a cohort of one surface."""
    names = NATIVE[stem].get("selectors")
    if names is None:
        return 0
    surface = case["setup"]["surface"]
    return names.index(f"{surface}:{case['limits']['max_size']}" if surface == "section" else surface)


def native_cases(stem, corpus=CORPUS):
    """A native cohort's reviewed cases: input, surface selector, partitions and expected observation."""
    cohort = NATIVE[stem]
    bundle = select(corpus / f"{stem}.json", stem, cohort["law"])
    cases = []
    for case in bundle["cases"]:
        source = bundle["objects"][case["digest"]]
        raw = frozen_input(source) if isinstance(source, dict) else bytes.fromhex(source)
        limits = cohort.get("limits")
        if limits is not None and (case["limits"] != limits or len(raw) > limits["input_bytes"]):
            raise ValueError(f"{case['id']}: wrong limits or input above bound")
        expected = case["expected"]
        streaming = cohort.get("streaming", False)
        keys(expected, "class", "projection_hex", *(("partials",) if streaming else ()))
        if (case["input_kind"], case["oracle"]["name"]) != (cohort["input_kind"], cohort["oracle"]):
            raise ValueError(f"{case['id']}: wrong input kind or oracle")
        if expected["class"] not in cohort["classes"]:
            raise ValueError(f"{case['id']}: unknown class {expected['class']!r}")
        if streaming:
            ends = [partition(schedule, len(raw)) for schedule in case["schedules"]]
            partials = expected["partials"]
            if not isinstance(partials, list) or len(partials) != len(ends):
                raise ValueError(f"{case['id']}: one partial count per schedule")
        elif case["schedules"] != [{"kind": "contiguous"}]:
            raise ValueError(f"{case['id']}: a whole-input decoder has the contiguous schedule")
        else:
            ends, partials = [], []
        cases.append({"id": case["id"], "input": raw, "reference": source.get("path") if isinstance(source, dict) else None,
                      "selector": selector(stem, case), "ends": ends,
                      "partials": [number(n, 0, len(raw) + 1) for n in partials], "class": expected["class"],
                      "projection": bytes.fromhex(expected["projection_hex"])})
    return cases


def packed(ends):
    return b"".join(struct.pack(">H", end) for end in ends)


def native_rows(stem, corpus=CORPUS):
    """Rows `id class selector input projection schedules`; a frozen input is `@path`."""
    def field(data):
        return data.hex() or "-"
    rows = []
    for case in native_cases(stem, corpus):
        schedules = ",".join(f"{field(packed(ends))}:{partial}" for ends, partial in zip(case["ends"], case["partials"]))
        source = f"@{case['reference']}" if case["reference"] else field(case["input"])
        rows.append(f"{case['id']} {case['class']} {case['selector']} {source} "
                    f"{field(case['projection'])} {schedules or '-'}\n")
    return "".join(rows)


def projection_literal(stem, text):
    prefix = f"const {NATIVE[stem]['constant']}: String ="
    matches = list(re.finditer(rf'^{re.escape(prefix)}\s*("[^\n]*")$', text, re.MULTILINE))
    if len(matches) != 1:
        raise ValueError(f"expected one {prefix} declaration")
    return matches[0]


def byte_bound(stem, source):
    """The owner source's declared byte bound, for a cohort whose cases carry one."""
    declaration = NATIVE[stem].get("bound")
    if declaration is None:
        return None, None
    name, constant = declaration
    path = source.parent / name
    matches = re.findall(rf'^const {re.escape(constant)}: u64 = (\d+)\s*$', path.read_text(), re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"{path}: expected one {constant}")
    return constant, int(matches[0])


def check_projection(stem, source, corpus=CORPUS):
    if projection_literal(stem, source.read_text())[1] != json.dumps(native_rows(stem, corpus)):
        raise ValueError(f"{source}: stale {NATIVE[stem]['constant']} for {stem}")
    constant, limit = byte_bound(stem, source)
    if constant is not None:
        for case in select(corpus / f"{stem}.json", stem, NATIVE[stem]["law"])["cases"]:
            if case["limits"].get("crypto_bytes") != limit:
                raise ValueError(f"{case['id']}: crypto_bytes {case['limits'].get('crypto_bytes')} is not {constant} {limit}")


def project(stem, write, checkout=None):
    """The cohort's projection line; `write` replaces it in the owner source, in `checkout`
    for a cohort another repository owns."""
    cohort = NATIVE[stem]
    literal = json.dumps(native_rows(stem))
    if write:
        if "repository" in cohort and checkout is None:
            raise ValueError(f"{stem}: name the {cohort['repository']} checkout to write with --checkout")
        source = (checkout if "repository" in cohort else ROOT) / cohort["source"]
        text = source.read_text()
        start, end = projection_literal(stem, text).span(1)
        source.write_text(text[:start] + literal + text[end:])
    return f"const {cohort['constant']}: String = {literal}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    project_http = commands.add_parser("http1")
    project_http.add_argument("bundle", type=Path)
    rows = commands.add_parser("rows", help="a native cohort's projection constant")
    rows.add_argument("stem", choices=sorted(NATIVE))
    rows.add_argument("--write", action="store_true", help="replace the constant in the owner source")
    rows.add_argument("--checkout", type=Path, help="the owner repository's checkout, for its cohorts")
    args = parser.parse_args()
    if args.command == "rows":
        line = project(args.stem, args.write, args.checkout)
        if not args.write:
            print(line)
    if args.command == "http1":
        bundle = select(args.bundle, "http1", "reviewed_fragmentation")
        rows = []
        for case in bundle["cases"]:
            try:
                body = http_body(case, bytes.fromhex(bundle["objects"][case["digest"]]))
            except (ValueError, TypeError, AttributeError) as error:
                raise ValueError(f"{case['id']}: {error}") from error
            rows.append(dict(id=case["id"], source=body))
        print(json.dumps(rows, sort_keys=True))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError) as error:
        raise SystemExit(str(error))
