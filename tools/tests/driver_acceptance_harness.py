"""G-161 Hirsel Drivers — Independent Verification acceptance harness helpers.

Honest Accounting:
  This module provides reusable, deterministic verification scaffolding for
  G-161 Executable Acceptance (Cases 1–8), Mandatory Removal Audits, and DRV-7
  paired cost measurements. Synthetic unit tests in
  `test_driver_acceptance_harness.py` validate this harness only and are NEVER
  counted as product acceptance checks against Compiler's integrated driver
  candidate (`0/8` product cases run until the candidate exists).
"""

from __future__ import annotations

from dataclasses import asdict, dataclass, field
import hashlib
import math
import os
from pathlib import Path
import random
import re
import shutil
import subprocess
import tempfile
from typing import Callable, Iterable, Mapping, Sequence


# ---------------------------------------------------------------------------
# Case 1: Stripped-core input tree, read-trace auditor, executable hasher
# ---------------------------------------------------------------------------

DEFAULT_CORE_ALLOWLIST: tuple[str, ...] = (
    "BUCK",
    "Cargo.toml",
    "Cargo.lock",
    "core/core",
    "core/std",
    "crates",
    "tools/buck2",
)

FORBIDDEN_CORE_PATH_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    (
        "runner_source_or_crate",
        re.compile(
            r"(?:^|/)(?:core/programs/runner|crates/hirsel-runner[^/]*)(?:/|$)",
            re.IGNORECASE,
        ),
    ),
    (
        "store_source_or_crate",
        re.compile(
            r"(?:^|/)(?:core/programs/store|crates/hirsel-store[^/]*)(?:/|$)",
            re.IGNORECASE,
        ),
    ),
    (
        "provider_archive",
        re.compile(
            r"(?:^|/)(?:provider-archives|providers|core-packages/(?:runner|store)[^/]*|[^/]*(?:runner|store|provider)[^/]*\.hpkg)(?:/|$)",
            re.IGNORECASE,
        ),
    ),
    (
        "sdk_artifact",
        re.compile(r"(?:^|/)(?:crates/hirsel-sdk|hirsel-sdk|sdk)(?:/|$)", re.IGNORECASE),
    ),
    (
        "cached_objects",
        re.compile(
            r"(?:^|/)(?:\.hirsel-cache|object-cache|cached-objects|target|buck-out)(?:/|$)",
            re.IGNORECASE,
        ),
    ),
    (
        "installed_images",
        re.compile(r"(?:^|/)(?:installed-images|installed-providers)(?:/|$)", re.IGNORECASE),
    ),
)

_STRACE_LINE_RE = re.compile(
    r"^(?:\[pid\s+\d+\]\s+|\d+\s+)?"
    r"(?P<syscall>openat2|openat|open|newfstatat|fstatat64|statx|lstat|stat|access|faccessat2|faccessat|readlinkat|readlink|execve)"
    r"\((?P<args>.*)\)\s*=\s*(?P<ret>-?\d+)(?:\s+(?P<errno>[A-Z][A-Z0-9_]+))?"
)
_QUOTED_STR_RE = re.compile(r'"((?:[^"\\]|\\.)*)"')


@dataclass(frozen=True)
class FileRecord:
    relpath: str
    sha256: str
    size: int


@dataclass(frozen=True)
class StrippedTreeManifest:
    root: str
    files: tuple[FileRecord, ...]
    tree_digest: str
    excluded_forbidden: tuple[str, ...]


@dataclass(frozen=True)
class FileAccessRecord:
    syscall: str
    path: str
    succeeded: bool
    errno: str | None = None


@dataclass(frozen=True)
class ReadAuditViolation:
    rule: str
    syscall: str
    path: str
    succeeded: bool
    errno: str | None


@dataclass(frozen=True)
class ReadAuditReport:
    ok: bool
    total_lookups: int
    failed_lookups: int
    violations: tuple[ReadAuditViolation, ...]


@dataclass(frozen=True)
class ExecutableHashComparison:
    ok: bool
    matched: tuple[str, ...]
    mismatched: dict[str, tuple[str, str]]
    missing_in_stripped: tuple[str, ...]
    missing_in_full: tuple[str, ...]


def hash_file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(65536):
            digest.update(chunk)
    return digest.hexdigest()


def _normalize_relpath(path: str) -> str:
    return path.replace("\\", "/").lstrip("./")


def match_forbidden_core_path(
    path: str,
    forbidden_patterns: Sequence[tuple[str, re.Pattern[str]]] = FORBIDDEN_CORE_PATH_PATTERNS,
) -> str | None:
    normalized = path.replace("\\", "/")
    for label, pattern in forbidden_patterns:
        if pattern.search(normalized):
            return label
    return None


def _is_allowlisted(relpath: str, allowlist: Sequence[str]) -> bool:
    norm = _normalize_relpath(relpath)
    for entry in allowlist:
        clean = _normalize_relpath(entry).rstrip("/")
        if norm == clean or norm.startswith(clean + "/"):
            return True
    return False


def materialize_stripped_core_tree(
    src_root: Path,
    dst_root: Path,
    allowlist: Sequence[str] = DEFAULT_CORE_ALLOWLIST,
    forbidden_patterns: Sequence[tuple[str, re.Pattern[str]]] = FORBIDDEN_CORE_PATH_PATTERNS,
) -> StrippedTreeManifest:
    """Copy an allowlisted core-only input tree, excluding all forbidden paths."""
    src_resolved = src_root.resolve()
    dst_root.mkdir(parents=True, exist_ok=True)
    records: list[FileRecord] = []
    excluded_forbidden: list[str] = []

    for dirpath, dirnames, filenames in os.walk(src_resolved, followlinks=False):
        dirnames.sort()
        filenames.sort()
        current = Path(dirpath)
        rel_dir = current.relative_to(src_resolved).as_posix()

        kept_dirs: list[str] = []
        for dirname in dirnames:
            rel_sub = dirname if rel_dir == "." else f"{rel_dir}/{dirname}"
            if match_forbidden_core_path(rel_sub, forbidden_patterns) is not None:
                excluded_forbidden.append(rel_sub + "/")
                continue
            kept_dirs.append(dirname)
        dirnames[:] = kept_dirs

        for filename in filenames:
            rel_file = filename if rel_dir == "." else f"{rel_dir}/{filename}"
            if match_forbidden_core_path(rel_file, forbidden_patterns) is not None:
                excluded_forbidden.append(rel_file)
                continue
            if not _is_allowlisted(rel_file, allowlist):
                continue

            src_file = current / filename
            if src_file.is_symlink():
                target = src_file.resolve()
                try:
                    target.relative_to(src_resolved)
                except ValueError as exc:
                    raise ValueError(f"symlink escape outside source root: {rel_file}") from exc

            dst_file = dst_root / rel_file
            dst_file.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src_file, dst_file)
            records.append(
                FileRecord(
                    relpath=rel_file,
                    sha256=hash_file_sha256(dst_file),
                    size=dst_file.stat().st_size,
                )
            )

    records.sort(key=lambda r: r.relpath)
    excluded_forbidden.sort()
    tree_hasher = hashlib.sha256()
    for rec in records:
        tree_hasher.update(f"{rec.relpath}\0{rec.sha256}\0{rec.size}\n".encode("utf-8"))

    return StrippedTreeManifest(
        root=str(dst_root),
        files=tuple(records),
        tree_digest=tree_hasher.hexdigest(),
        excluded_forbidden=tuple(excluded_forbidden),
    )


def parse_strace_file_lookups(strace_text: str) -> list[FileAccessRecord]:
    """Parse strace file-access output, preserving failed ENOENT lookups."""
    records: list[FileAccessRecord] = []
    for raw_line in strace_text.splitlines():
        line = raw_line.strip()
        match = _STRACE_LINE_RE.match(line)
        if not match:
            continue
        syscall = match.group("syscall")
        args = match.group("args")
        ret = int(match.group("ret"))
        errno = match.group("errno")
        quoted = _QUOTED_STR_RE.findall(args)
        if not quoted:
            continue
        path = quoted[0]
        records.append(
            FileAccessRecord(
                syscall=syscall,
                path=path,
                succeeded=ret >= 0,
                errno=None if ret >= 0 else errno,
            )
        )
    return records


def audit_file_reads(
    records: Sequence[FileAccessRecord],
    forbidden_patterns: Sequence[tuple[str, re.Pattern[str]]] = FORBIDDEN_CORE_PATH_PATTERNS,
) -> ReadAuditReport:
    """Flag any read or failed lookup (including ENOENT) of a forbidden path."""
    violations: list[ReadAuditViolation] = []
    failed_count = 0
    for rec in records:
        if not rec.succeeded:
            failed_count += 1
        rule = match_forbidden_core_path(rec.path, forbidden_patterns)
        if rule is not None:
            violations.append(
                ReadAuditViolation(
                    rule=rule,
                    syscall=rec.syscall,
                    path=rec.path,
                    succeeded=rec.succeeded,
                    errno=rec.errno,
                )
            )
    return ReadAuditReport(
        ok=len(violations) == 0,
        total_lookups=len(records),
        failed_lookups=failed_count,
        violations=tuple(violations),
    )


def trace_command_file_reads(
    argv: Sequence[str],
    *,
    cwd: Path | None = None,
    env: Mapping[str, str] | None = None,
    forbidden_patterns: Sequence[tuple[str, re.Pattern[str]]] = FORBIDDEN_CORE_PATH_PATTERNS,
    timeout_s: float = 30.0,
) -> tuple[subprocess.CompletedProcess[str], ReadAuditReport]:
    """Run a command under `strace -f -e trace=file` and audit all file lookups."""
    strace_bin = shutil.which("strace")
    if not strace_bin:
        raise RuntimeError("strace is required for live file-read auditing")
    with tempfile.NamedTemporaryFile(prefix="hirsel-read-trace-", suffix=".log", delete=False) as tf:
        trace_path = Path(tf.name)
    try:
        cmd = [strace_bin, "-f", "-e", "trace=file", "-o", str(trace_path), "--", *argv]
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            env=dict(env) if env is not None else None,
            capture_output=True,
            text=True,
            timeout=timeout_s,
            check=False,
        )
        trace_text = trace_path.read_text(encoding="utf-8", errors="replace")
        records = parse_strace_file_lookups(trace_text)
        report = audit_file_reads(records, forbidden_patterns=forbidden_patterns)
        return proc, report
    finally:
        trace_path.unlink(missing_ok=True)


def compare_core_executable_hashes(
    stripped_bins: Mapping[str, Path],
    full_bins: Mapping[str, Path],
) -> ExecutableHashComparison:
    """Compare SHA-256 hashes of stripped vs full-distribution core executables."""
    stripped_keys = set(stripped_bins.keys())
    full_keys = set(full_bins.keys())
    missing_in_stripped = tuple(sorted(full_keys - stripped_keys))
    missing_in_full = tuple(sorted(stripped_keys - full_keys))
    matched: list[str] = []
    mismatched: dict[str, tuple[str, str]] = {}

    for name in sorted(stripped_keys & full_keys):
        h_stripped = hash_file_sha256(stripped_bins[name])
        h_full = hash_file_sha256(full_bins[name])
        if h_stripped == h_full:
            matched.append(name)
        else:
            mismatched[name] = (h_stripped, h_full)

    ok = not missing_in_stripped and not missing_in_full and not mismatched
    return ExecutableHashComparison(
        ok=ok,
        matched=tuple(matched),
        mismatched=mismatched,
        missing_in_stripped=missing_in_stripped,
        missing_in_full=missing_in_full,
    )


# ---------------------------------------------------------------------------
# Mandatory Removal Audit Scanner (17 baseline special-case rules)
# ---------------------------------------------------------------------------

SCAN_SELF_SKIP: frozenset[str] = frozenset(
    {
        "tools/tests/driver_acceptance_harness.py",
        "tools/tests/test_driver_acceptance_harness.py",
    }
)

SCAN_ALLOWED_ROOTS: tuple[str, ...] = ("crates", "core", "docs")
SCAN_ALLOWED_SUFFIXES: tuple[str, ...] = (".rs", ".hirsel", ".hcfg", ".md", ".py")


@dataclass(frozen=True)
class RemovalRule:
    rule_id: str
    description: str
    legacy_paths: tuple[str, ...]
    pattern: re.Pattern[str]
    scope_prefixes: tuple[str, ...] = ("crates/",)


MANDATORY_REMOVAL_RULES: tuple[RemovalRule, ...] = (
    RemovalRule(
        rule_id="factory_scrape",
        description="Factory scrape and adapter placement probe in code-admission",
        legacy_paths=("crates/hirsel-code-admission/src/placement.rs",),
        pattern=re.compile(r"\b(?:adapter_identity|scrape_factory|PlaceSelection)\b"),
        scope_prefixes=("crates/hirsel-code-admission/",),
    ),
    RemovalRule(
        rule_id="registry_recognition",
        description="Compiler Registry recognition in pack activation",
        legacy_paths=("crates/hirsel-core-front/src/body/pack_activation.rs",),
        pattern=re.compile(r"\b(?:PackActivation|pack_activation)\b"),
        scope_prefixes=("crates/hirsel-core-front/",),
    ),
    RemovalRule(
        rule_id="same_package_rule",
        description="Same-package rule, magic entry names, and Serve/Replay checks",
        legacy_paths=(),
        pattern=re.compile(r"\b(?:PlaceSelection|ProgramExportRole|serving_selection)\b"),
        scope_prefixes=("crates/hirsel-core-driver/src/program_exports.rs",),
    ),
    RemovalRule(
        rule_id="private_module_exceptions",
        description="Private module exceptions and toolchain Runner name checks in pack witness",
        legacy_paths=(),
        pattern=re.compile(r"\b(?:pack_outputs_admitted|is_toolchain_runner)\b"),
        scope_prefixes=("crates/hirsel-core-front/src/body/pack_witness.rs",),
    ),
    RemovalRule(
        rule_id="runner_operations",
        description="Hard-coded Runner RtOp variants in CoreIR runtime binding",
        legacy_paths=("crates/hirsel-core-ir/src/ir/runtime_types/binding.rs",),
        pattern=re.compile(
            r"\bRtOp::Runner(?:Compute|Granted|TransactLocal|TransactServe|TransactResume|TransactTrigger|TransactAttempt|Query|FencedAttempt)\b"
        ),
        scope_prefixes=("crates/hirsel-core-ir/",),
    ),
    RemovalRule(
        rule_id="hard_coded_tags",
        description="Hard-coded Runner operation tags in code admission",
        legacy_paths=(),
        pattern=re.compile(r"\bRtOp::Runner(?:Compute|Granted|Transact|Query|FencedAttempt)\w*\b"),
        scope_prefixes=("crates/hirsel-core-driver/src/code_admission/operation_tags.rs",),
    ),
    RemovalRule(
        rule_id="native_root_lists",
        description="Special native root lists for Place serving entries",
        legacy_paths=(),
        pattern=re.compile(r"\b(?:PlaceSelection|serving_selection|place_roots)\b"),
        scope_prefixes=("crates/hirsel-core-driver/src/native_entry.rs",),
    ),
    RemovalRule(
        rule_id="activation_candidates",
        description="Dedicated activation candidate discovery in native module emission",
        legacy_paths=("crates/hirsel-core-driver/src/native_module/activation.rs",),
        pattern=re.compile(r"\b(?:activation_candidates|PackActivation|collect_activations)\b"),
        scope_prefixes=("crates/hirsel-core-driver/src/native_module/",),
    ),
    RemovalRule(
        rule_id="dedicated_place_linker",
        description="Dedicated Place linker and parallel Place member/object caches",
        legacy_paths=("crates/hirsel-core-driver/src/place_image.rs",),
        pattern=re.compile(
            r"\b(?:evaluate_packed_describe|read_packed_launch|dev_serving_plan|has_placement)\b"
        ),
        scope_prefixes=("crates/hirsel-core-driver/",),
    ),
    RemovalRule(
        rule_id="special_roles",
        description="Special Replay/Publish export roles in module reader",
        legacy_paths=(),
        pattern=re.compile(r"\b(?:ExportRole::Replay|ExportRole::Publish|ProgramExportRole)\b"),
        scope_prefixes=("crates/hirsel-mod/",),
    ),
    RemovalRule(
        rule_id="manifest_place_sizing_roles",
        description="Manifest Place, n_place, program.sizing, and Replay|Publish roles",
        legacy_paths=(),
        pattern=re.compile(
            r"(?:\bpub type Place\s*:\s*codec\b|\bn_place\s*:\s*Option\[u64\]|\bsizing\s*:\s*Option\[String\]|\bpub type Role\s*:\s*codec\s*=\s*Replay\s*\|\s*Publish\b)"
        ),
        scope_prefixes=("crates/hirsel-config-schema/schemas/",),
    ),
    RemovalRule(
        rule_id="compiler_sizing_entry",
        description="Compiler-side sizing entry validation and n_place checks",
        legacy_paths=(),
        pattern=re.compile(r"\b(?:n_place|program\.sizing|sizing_entry|validate_sizing)\b"),
        scope_prefixes=("crates/hirsel-core-driver/src/validation.rs",),
    ),
    RemovalRule(
        rule_id="launch_constants_codecs",
        description="Runner-specific launch constants and Describe/sizing codecs in core-ids",
        legacy_paths=(),
        pattern=re.compile(
            r"\b(?:HUB_PLACES_RIGHT|PLACES_ENABLED_RIGHT|FORK_PLACE_RIGHT|DESCRIBE_VERSION|MAX_SIZING_DECLARATION|SIZING_DECLARATION_VERSION)\b"
        ),
        scope_prefixes=("crates/hirsel-core-ids/src/launch.rs",),
    ),
    RemovalRule(
        rule_id="event_scan",
        description="Compiler event-specific EventLimits scan",
        legacy_paths=("crates/hirsel-core-front/src/constants/event_limits.rs",),
        pattern=re.compile(r"\b(?:find_event_limits|check_all_event_limits)\b"),
        scope_prefixes=("crates/hirsel-core-front/",),
    ),
    RemovalRule(
        rule_id="sdk_source_synthesis",
        description="SDK source synthesis for library Place Describe entry",
        legacy_paths=("crates/hirsel-core-driver/src/sdk_place.rs",),
        pattern=re.compile(r"\bcheck_for_sdk\b"),
        scope_prefixes=("crates/hirsel-core-driver/",),
    ),
    RemovalRule(
        rule_id="starter_startup",
        description="Legacy starter startup boilerplate and hosted launch helpers",
        legacy_paths=(),
        pattern=re.compile(
            r"\b(?:launch_factory|launch_server|launch_with|store_place|serve_main|serve_installed|class_install_projection|prepare_projection|PlaceSetup|PlaceConfig)\b"
        ),
        scope_prefixes=("crates/hirsel-cli/src/place_starter/", "core/programs/runner/"),
    ),
    RemovalRule(
        rule_id="heuristic_mismatch_guessing",
        description="Heuristic structural mismatch guessing in call diagnostics",
        legacy_paths=(),
        pattern=re.compile(r"\bfn\s+written_mismatch\b"),
        scope_prefixes=("crates/hirsel-core-front/",),
    ),
)


def _iter_repo_files(repo_root: Path, scope_prefixes: Sequence[str]) -> Iterable[tuple[str, Path]]:
    seen: set[str] = set()
    for prefix in scope_prefixes:
        target = repo_root / prefix.rstrip("/")
        if not target.exists():
            continue
        if target.is_file():
            rel = target.relative_to(repo_root).as_posix()
            if rel not in seen and rel not in SCAN_SELF_SKIP:
                seen.add(rel)
                yield rel, target
            continue
        for dirpath, dirnames, filenames in os.walk(target):
            dirnames.sort()
            filenames.sort()
            for filename in filenames:
                if not filename.endswith(SCAN_ALLOWED_SUFFIXES):
                    continue
                full = Path(dirpath) / filename
                rel = full.relative_to(repo_root).as_posix()
                if rel not in seen and rel not in SCAN_SELF_SKIP:
                    seen.add(rel)
                    yield rel, full


def scan_driver_removals(
    repo_root: Path,
    rules: Sequence[RemovalRule] = MANDATORY_REMOVAL_RULES,
) -> dict[str, object]:
    """Audit a repository tree against every mandatory driver removal rule."""
    legacy_file_hits: dict[str, list[str]] = {}
    pattern_hits: dict[str, list[str]] = {}
    per_rule: dict[str, dict[str, object]] = {}

    for rule in rules:
        found_legacy = [
            rel for rel in rule.legacy_paths if (repo_root / rel).exists()
        ]
        found_patterns: list[str] = []
        for rel, full in _iter_repo_files(repo_root, rule.scope_prefixes):
            text = full.read_text(encoding="utf-8", errors="replace")
            if rule.pattern.search(text):
                found_patterns.append(rel)
        found_patterns.sort()

        if found_legacy:
            legacy_file_hits[rule.rule_id] = found_legacy
        if found_patterns:
            pattern_hits[rule.rule_id] = found_patterns
        per_rule[rule.rule_id] = {
            "description": rule.description,
            "clean": not found_legacy and not found_patterns,
            "legacy_files": found_legacy,
            "pattern_files": found_patterns,
        }

    clean = not legacy_file_hits and not pattern_hits
    return {
        "clean": clean,
        "rule_count": len(rules),
        "failed_rule_count": sum(1 for entry in per_rule.values() if not entry["clean"]),
        "legacy_file_hits": legacy_file_hits,
        "pattern_hits": pattern_hits,
        "rules": per_rule,
    }


# ---------------------------------------------------------------------------
# DRV-7: Paired Cost Harness (30 cold / 100 warm alternating pairs + 95% UCB)
# ---------------------------------------------------------------------------

COLD_MIN_PAIRS = 30
WARM_MIN_PAIRS = 100
DRV7_COLD_MEDIAN_CAP = 0.02
DRV7_WARM_P95_CAP = 0.05
DRV7_RSS_P95_CAP = 0.05


@dataclass(frozen=True)
class ScenarioMetrics:
    elapsed_ns: float
    instructions: float
    peak_rss_kib: float
    body_checks: int | None = None
    specialization_count: int | None = None
    object_emissions: int | None = None
    artifact_bytes: int | None = None
    patch_eligible: bool | None = None
    fallback_reason: str | None = None


@dataclass(frozen=True)
class PairedSample:
    pair_index: int
    order: tuple[str, str]
    control: ScenarioMetrics
    candidate: ScenarioMetrics


@dataclass(frozen=True)
class PairedScenarioRun:
    scenario_id: str
    mode: str  # "cold" or "warm"
    pairs: tuple[PairedSample, ...]


@dataclass(frozen=True)
class MetricGateResult:
    metric: str
    statistic: str
    control_value: float
    candidate_value: float
    relative_change: float
    upper_confidence_bound_95: float
    budget_cap: float
    passed: bool


@dataclass(frozen=True)
class PairedGateReport:
    scenario_id: str
    mode: str
    pair_count: int
    min_pairs: int
    ab_pairs: int
    ba_pairs: int
    complete: bool
    passed: bool
    reasons: tuple[str, ...]
    metrics: dict[str, MetricGateResult] = field(default_factory=dict)

    def to_dict(self) -> dict[str, object]:
        return asdict(self)


def alternating_pair_schedule(pair_count: int) -> list[tuple[int, str, str]]:
    """Return a strictly alternating A/B, B/A execution schedule."""
    if pair_count < 0:
        raise ValueError("pair_count must be non-negative")
    schedule: list[tuple[int, str, str]] = []
    for idx in range(pair_count):
        if idx % 2 == 0:
            schedule.append((idx, "A", "B"))
        else:
            schedule.append((idx, "B", "A"))
    return schedule


def run_paired_scenario(
    scenario_id: str,
    mode: str,
    measure_control: Callable[[int], ScenarioMetrics],
    measure_candidate: Callable[[int], ScenarioMetrics],
    *,
    pair_count: int | None = None,
) -> PairedScenarioRun:
    """Execute a paired A/B comparison in strict alternating A/B, B/A order."""
    if mode not in ("cold", "warm"):
        raise ValueError(f"unsupported mode {mode!r}; expected 'cold' or 'warm'")
    count = (COLD_MIN_PAIRS if mode == "cold" else WARM_MIN_PAIRS) if pair_count is None else pair_count
    samples: list[PairedSample] = []
    for idx, first, second in alternating_pair_schedule(count):
        if first == "A":
            ctrl = measure_control(idx)
            cand = measure_candidate(idx)
        else:
            cand = measure_candidate(idx)
            ctrl = measure_control(idx)
        samples.append(PairedSample(pair_index=idx, order=(first, second), control=ctrl, candidate=cand))
    return PairedScenarioRun(scenario_id=scenario_id, mode=mode, pairs=tuple(samples))


def _quantile(values: Sequence[float], q: float) -> float:
    if not values:
        raise ValueError("cannot compute quantile of empty sequence")
    ordered = sorted(values)
    if len(ordered) == 1:
        return float(ordered[0])
    pos = q * (len(ordered) - 1)
    lo = math.floor(pos)
    hi = math.ceil(pos)
    if lo == hi:
        return float(ordered[lo])
    frac = pos - lo
    return float(ordered[lo] + frac * (ordered[hi] - ordered[lo]))


def paired_relative_upper_bound(
    control: Sequence[float],
    candidate: Sequence[float],
    *,
    quantile: float,
    confidence: float = 0.95,
    resamples: int = 2000,
    seed: int = 0xD60007,
) -> tuple[float, float, float, float]:
    """Resample complete (control, candidate) pairs for the paired 95% UCB.

    Returns (control_stat, candidate_stat, point_relative_change, upper_bound).
    """
    n = len(control)
    if n == 0 or n != len(candidate):
        raise ValueError("control and candidate sequences must be non-empty and equal length")
    ctrl_stat = _quantile(control, quantile)
    cand_stat = _quantile(candidate, quantile)
    if ctrl_stat <= 0.0:
        raise ValueError("control statistic must be positive")
    point_rel = (cand_stat - ctrl_stat) / ctrl_stat

    rng = random.Random(seed)
    boot_deltas: list[float] = []
    for _ in range(resamples):
        indices = [rng.randrange(n) for _ in range(n)]
        b_ctrl = [control[i] for i in indices]
        b_cand = [candidate[i] for i in indices]
        c_val = _quantile(b_ctrl, quantile)
        t_val = _quantile(b_cand, quantile)
        boot_deltas.append((t_val - c_val) / c_val)
    ucb = _quantile(boot_deltas, confidence)
    return ctrl_stat, cand_stat, point_rel, ucb


def evaluate_paired_run(
    run: PairedScenarioRun,
    *,
    existing_budgets: Mapping[str, float] | None = None,
    resamples: int = 2000,
    seed: int = 0xD60007,
) -> PairedGateReport:
    """Evaluate a paired run against DRV-7 budgets and structural completeness."""
    if run.mode not in ("cold", "warm"):
        raise ValueError(f"unsupported mode {run.mode!r}")
    min_pairs = COLD_MIN_PAIRS if run.mode == "cold" else WARM_MIN_PAIRS
    ab_pairs = sum(1 for p in run.pairs if p.order == ("A", "B"))
    ba_pairs = sum(1 for p in run.pairs if p.order == ("B", "A"))
    reasons: list[str] = []

    if len(run.pairs) < min_pairs:
        reasons.append(
            f"incomplete run: {len(run.pairs)} pairs < required minimum {min_pairs} for {run.mode}"
        )
    if abs(ab_pairs - ba_pairs) > 1 or (ab_pairs + ba_pairs) != len(run.pairs):
        reasons.append(f"unbalanced alternation: A/B={ab_pairs}, B/A={ba_pairs}")

    for idx, sample in enumerate(run.pairs):
        for side_name, m in (("control", sample.control), ("candidate", sample.candidate)):
            for field_name in ("elapsed_ns", "instructions", "peak_rss_kib"):
                val = getattr(m, field_name)
                if not math.isfinite(val) or val <= 0.0:
                    reasons.append(f"pair {idx} {side_name}.{field_name} invalid: {val!r}")

    complete = len(reasons) == 0
    if not complete:
        return PairedGateReport(
            scenario_id=run.scenario_id,
            mode=run.mode,
            pair_count=len(run.pairs),
            min_pairs=min_pairs,
            ab_pairs=ab_pairs,
            ba_pairs=ba_pairs,
            complete=False,
            passed=False,
            reasons=tuple(reasons),
            metrics={},
        )

    time_q = 0.50 if run.mode == "cold" else 0.95
    time_stat = "median" if run.mode == "cold" else "p95"
    time_cap = DRV7_COLD_MEDIAN_CAP if run.mode == "cold" else DRV7_WARM_P95_CAP

    metric_specs = (
        ("elapsed_ns", time_q, time_stat, time_cap),
        ("instructions", time_q, time_stat, time_cap),
        ("peak_rss_kib", 0.95, "p95", DRV7_RSS_P95_CAP),
    )

    results: dict[str, MetricGateResult] = {}
    all_ok = True
    for offset, (field_name, q, stat_name, drv7_cap) in enumerate(metric_specs):
        cap = drv7_cap
        if existing_budgets and field_name in existing_budgets:
            cap = min(cap, float(existing_budgets[field_name]))
        ctrl_vals = [float(getattr(p.control, field_name)) for p in run.pairs]
        cand_vals = [float(getattr(p.candidate, field_name)) for p in run.pairs]
        c_stat, t_stat, rel, ucb = paired_relative_upper_bound(
            ctrl_vals,
            cand_vals,
            quantile=q,
            resamples=resamples,
            seed=seed + offset,
        )
        ok = ucb <= cap
        if not ok:
            all_ok = False
            reasons.append(
                f"{field_name} ({stat_name}) paired 95% UCB {ucb:.4%} exceeds cap {cap:.4%}"
            )
        results[field_name] = MetricGateResult(
            metric=field_name,
            statistic=stat_name,
            control_value=c_stat,
            candidate_value=t_stat,
            relative_change=rel,
            upper_confidence_bound_95=ucb,
            budget_cap=cap,
            passed=ok,
        )

    return PairedGateReport(
        scenario_id=run.scenario_id,
        mode=run.mode,
        pair_count=len(run.pairs),
        min_pairs=min_pairs,
        ab_pairs=ab_pairs,
        ba_pairs=ba_pairs,
        complete=True,
        passed=all_ok,
        reasons=tuple(reasons),
        metrics=results,
    )
