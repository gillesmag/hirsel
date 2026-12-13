#!/usr/bin/env python3
"""Lightweight targeted mutator for pure .hirsel state-machine modules.

Applies four high-signal operator classes:
  1. cmp: comparison boundaries (< <-> <=, > <-> >=, == <-> !=)
  2. threshold: 0 / 1 / + 1 / - 1 boundary shifts (e.g., != 0 <-> > 1, + 1 <-> + 0 / - 1)
  3. reset: deletion of single-line `*.<field> = 0` / `*.<field> = false` resets
  4. bool: boolean combinator flips (&& <-> ||)
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]


@dataclass(frozen=True)
class Mutant:
    index: int
    kind: str
    line: int
    before: str
    after: str
    description: str


@dataclass(frozen=True)
class MutantResult:
    mutant: Mutant
    status: str  # killed | survived | unviable | timeout
    detail: str = ""


@dataclass(frozen=True)
class HirselMutantTarget:
    name: str
    file: str
    package: str
    exact: tuple[str, ...] = ()
    functions: tuple[str, ...] = ()


ALLOWLIST: tuple[HirselMutantTarget, ...] = (
    HirselMutantTarget(
        name="store-tiered-cache",
        file="core/programs/store/store-tiered-cache.hirsel",
        package="core/programs/store",
        exact=("store@1/store/test_l70_cache_overlap",),
    ),
    HirselMutantTarget(
        name="store-s3fifo",
        file="core/programs/store/store-s3fifo.hirsel",
        package="core/programs/store",
        exact=(
            "store@1/store/test_s3fifo_nvme_pins",
            "store@1/store/test_s3fifo_nvme_unlink_failure",
        ),
        functions=("s3fifo_step",),
    ),
)

TARGETS_BY_NAME = {target.name: target for target in ALLOWLIST}

_CMP_SWAPS = (("<=", "<"), (">=", ">"), ("==", "!="), ("!=", "=="), ("<", "<="), (">", ">="))
_RESET_RE = re.compile(r"^(\s*)([A-Za-z_][\w.]*\.[A-Za-z_]\w*\s*=\s*(?:0(?:u\d+|i\d+)?|false))\s*(?://.*)?$")
_FN_RE = re.compile(r"^\s*(?:pub\s+)?fn\s+([A-Za-z_]\w*)\b")
_SKIP_LINE_RE = re.compile(r"^\s*(?:pub\s+)?(?:const|type|use|import|@)\b")
_THRESHOLD_PATTERNS = (
    (re.compile(r"!=\s*0(?:u\d+|i\d+)?\b"), "> 1", "threshold !=0 -> >1"),
    (re.compile(r">\s*0(?:u\d+|i\d+)?\b"), "> 1", "threshold >0 -> >1"),
    (re.compile(r">\s*1(?:u\d+|i\d+)?\b"), "!= 0", "threshold >1 -> !=0"),
    (re.compile(r"(?<![+-])\+\s*1(?:u\d+|i\d+)?\b"), "+ 0", "threshold +1 -> +0"),
    (re.compile(r"(?<![+-])\+\s*1(?:u\d+|i\d+)?\b"), "- 1", "threshold +1 -> -1"),
    (re.compile(r"(?<![+-])-\s*1(?:u\d+|i\d+)?\b"), "+ 1", "threshold -1 -> +1"),
)


def _code_spans(line: str) -> list[tuple[int, int]]:
    """Return (start, end) slices of code outside string/char literals and // comments."""
    spans: list[tuple[int, int]] = []
    start = 0
    i, n = 0, len(line)
    while i < n:
        ch = line[i]
        if ch == "/" and i + 1 < n and line[i + 1] == "/":
            if start < i:
                spans.append((start, i))
            return spans
        if ch == '"':
            if start < i:
                spans.append((start, i))
            i += 1
            while i < n:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if line[i] == '"':
                    i += 1
                    break
                i += 1
            start = i
            continue
        i += 1
    if start < n:
        spans.append((start, n))
    return spans


def _is_cmp_at(line: str, pos: int, op: str) -> bool:
    if not line.startswith(op, pos):
        return False
    prev = line[pos - 1] if pos > 0 else ""
    nxt = line[pos + len(op)] if pos + len(op) < len(line) else ""
    if op == "<" and (prev == "<" or nxt in ("=", "<")):
        return False
    if op == ">" and (prev in ("-", "=", ">") or nxt in ("=", ">")):
        return False
    if op in ("<=", ">=") and prev == op[0]:
        return False
    if op == "==" and (prev == "=" or nxt == "="):
        return False
    return True


def generate_mutants(source: str, *, functions: tuple[str, ...] = ()) -> list[Mutant]:
    """Generate all targeted mutants for a .hirsel source string."""
    lines = source.splitlines()
    mutants: list[Mutant] = []
    in_fn: str | None = None
    brace_depth = 0
    wanted = set(functions)

    for lineno, line in enumerate(lines, start=1):
        fn_match = _FN_RE.match(line)
        if fn_match and brace_depth == 0:
            in_fn = fn_match.group(1)
        spans = _code_spans(line)
        code = "".join(line[s:e] for s, e in spans)
        active = not wanted or (in_fn in wanted)

        if active and code.strip() and not _SKIP_LINE_RE.match(line):
            reset = _RESET_RE.match(line)
            if reset:
                mutants.append(
                    Mutant(
                        index=len(mutants) + 1,
                        kind="reset",
                        line=lineno,
                        before=line,
                        after=f"{reset.group(1)}// mutant: omitted reset ({reset.group(2)})",
                        description=f"omit reset `{reset.group(2)}`",
                    )
                )

            for s, e in spans:
                i = s
                while i < e:
                    matched_op = None
                    for op, repl in _CMP_SWAPS:
                        if i + len(op) <= e and _is_cmp_at(line, i, op):
                            matched_op = (op, repl)
                            break
                    if matched_op is not None:
                        op, repl = matched_op
                        mutated = line[:i] + repl + line[i + len(op) :]
                        mutants.append(
                            Mutant(
                                index=len(mutants) + 1,
                                kind="cmp",
                                line=lineno,
                                before=line,
                                after=mutated,
                                description=f"cmp `{op}` -> `{repl}`",
                            )
                        )
                        i += len(op)
                        continue
                    if line.startswith("&&", i) and i + 2 <= e:
                        mutants.append(
                            Mutant(
                                index=len(mutants) + 1,
                                kind="bool",
                                line=lineno,
                                before=line,
                                after=line[:i] + "||" + line[i + 2 :],
                                description="bool `&&` -> `||`",
                            )
                        )
                        i += 2
                        continue
                    if line.startswith("||", i) and i + 2 <= e:
                        mutants.append(
                            Mutant(
                                index=len(mutants) + 1,
                                kind="bool",
                                line=lineno,
                                before=line,
                                after=line[:i] + "&&" + line[i + 2 :],
                                description="bool `||` -> `&&`",
                            )
                        )
                        i += 2
                        continue
                    i += 1

                seg = line[s:e]
                for pattern, repl, desc in _THRESHOLD_PATTERNS:
                    for m in pattern.finditer(seg):
                        start_pos = s + m.start()
                        end_pos = s + m.end()
                        mutated = line[:start_pos] + repl + line[end_pos:]
                        if mutated != line:
                            mutants.append(
                                Mutant(
                                    index=len(mutants) + 1,
                                    kind="threshold",
                                    line=lineno,
                                    before=line,
                                    after=mutated,
                                    description=desc,
                                )
                            )

        # A multi-line signature stays at depth 0 until its body opens, so the
        # function ends only when a line closes the body.
        opened = brace_depth > 0 or "{" in code
        brace_depth += code.count("{") - code.count("}")
        if brace_depth <= 0:
            brace_depth = 0
            if opened:
                in_fn = None

    return mutants


def apply_mutant(source: str, mutant: Mutant) -> str:
    lines = source.splitlines(keepends=True)
    idx = mutant.line - 1
    ending = "\n" if lines[idx].endswith("\n") else ""
    lines[idx] = mutant.after + ending
    return "".join(lines)


def classify_run(returncode: int, stdout: str, stderr: str) -> tuple[str, str]:
    """Classify a `hirsel test --json` run into killed, survived, or unviable."""
    if returncode == 0:
        return "survived", ""
    for raw in reversed(stdout.splitlines()):
        raw = raw.strip()
        if not raw.startswith("{"):
            continue
        try:
            payload = json.loads(raw)
        except ValueError:
            continue
        tests = (payload.get("result") or {}).get("tests")
        if isinstance(tests, list) and tests:
            failed = [t.get("definition", "?") for t in tests if t.get("passed") is not True]
            if failed:
                return "killed", ", ".join(failed)
    err = (stderr or stdout).strip().splitlines()
    return "unviable", err[-1] if err else f"exit {returncode}"


def _run_hirsel_test(
    compiler: Path,
    pkg_dir: Path,
    store_dir: Path,
    *,
    exact: tuple[str, ...],
    filter_text: str | None,
    timeout: int,
    libraries: Path,
) -> subprocess.CompletedProcess[str]:
    cmd = [
        str(compiler),
        "test",
        str(pkg_dir),
        "--libraries",
        str(libraries),
        "--backend",
        "cranelift",
        "--json",
        "--rerun",
        "--test-timeout",
        str(timeout),
        "--store",
        str(store_dir),
    ]
    for case in exact:
        cmd.extend(["--exact", case])
    if filter_text:
        cmd.extend(["--filter", filter_text])
    return subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=timeout + 30)


def _copy_tree(src: Path, dst: Path, *, hardlink: bool = False) -> None:
    copy_fn = os.link if hardlink else shutil.copy2
    shutil.copytree(
        src,
        dst,
        copy_function=copy_fn,
        ignore=shutil.ignore_patterns(".*", "target", "buck-out", "__pycache__"),
    )


def _prepare_template(package_dir: Path, template_root: Path) -> tuple[Path, Path]:
    """Copy package_dir (and its parent workspace if present) once into template_root.

    Returns (template_ws_root, relative_package_path).
    """
    package_dir = package_dir.resolve()
    parent = package_dir.parent
    if (parent / "hirsel.hcfg").is_file():
        ws_root = template_root / "ws"
        ws_root.mkdir(parents=True, exist_ok=True)
        staged: list[str] = []
        queue = [package_dir.name]
        while queue:
            name = queue.pop(0)
            if name in staged:
                continue
            src_dir = parent / name
            if not src_dir.is_dir():
                continue
            _copy_tree(src_dir, ws_root / name)
            staged.append(name)
            manifest = src_dir / "hirsel.hcfg"
            if manifest.is_file():
                for sibling in sorted(set(re.findall(r'"\.\./([A-Za-z0-9_.-]+)"', manifest.read_text(encoding="utf-8")))):
                    if sibling not in staged:
                        queue.append(sibling)
        members = ", ".join(f'"{m}"' for m in sorted(staged))
        (ws_root / "hirsel.hcfg").write_text(f"pkg_v1.Workspace(\n    members: [{members}],\n)\n", encoding="utf-8")
        return ws_root, Path(package_dir.name)
    pkg_dst = template_root / package_dir.name
    _copy_tree(package_dir, pkg_dst)
    return pkg_dst, Path(".")


def _stage_from_template(
    template_root: Path,
    rel_pkg: Path,
    rel_file: Path,
    dst_root: Path,
    content: str | None = None,
) -> Path:
    """Hardlink-clone template_root into dst_root and materialize only rel_file when mutated."""
    staged_root = dst_root / template_root.name
    _copy_tree(template_root, staged_root, hardlink=True)
    staged_pkg = staged_root / rel_pkg if rel_pkg != Path(".") else staged_root
    if content is not None:
        target_dst = staged_pkg / rel_file
        target_dst.unlink()
        target_dst.write_text(content, encoding="utf-8")
    return staged_pkg


def run_campaign(
    *,
    compiler: Path,
    target_file: Path,
    package_dir: Path,
    exact: tuple[str, ...] = (),
    filter_text: str | None = None,
    functions: tuple[str, ...] = (),
    jobs: int = 2,
    timeout: int = 60,
    libraries: Path = ROOT / "core",
) -> list[MutantResult]:
    source = target_file.read_text(encoding="utf-8")
    rel_file = target_file.resolve().relative_to(package_dir.resolve())
    mutants = generate_mutants(source, functions=functions)
    if not mutants:
        return []

    with tempfile.TemporaryDirectory(prefix="hirsel-mutants-") as work_root_str:
        work_root = Path(work_root_str)
        template_root, rel_pkg = _prepare_template(package_dir, work_root / "template")
        base_pkg = _stage_from_template(template_root, rel_pkg, rel_file, work_root / "baseline")
        base_store = work_root / "baseline-store"
        baseline = _run_hirsel_test(
            compiler, base_pkg, base_store, exact=exact, filter_text=filter_text, timeout=timeout, libraries=libraries
        )
        if baseline.returncode != 0:
            raise RuntimeError(f"baseline failed (exit {baseline.returncode}):\n{baseline.stderr or baseline.stdout}")

        def eval_one(mutant: Mutant) -> MutantResult:
            m_dir = work_root / f"m-{mutant.index}"
            m_pkg = _stage_from_template(
                template_root, rel_pkg, rel_file, m_dir, content=apply_mutant(source, mutant)
            )
            m_store = m_dir / "store"
            if base_store.exists():
                shutil.copytree(base_store, m_store)
            try:
                done = _run_hirsel_test(
                    compiler, m_pkg, m_store, exact=exact, filter_text=filter_text, timeout=timeout, libraries=libraries
                )
                status, detail = classify_run(done.returncode, done.stdout, done.stderr)
                return MutantResult(mutant=mutant, status=status, detail=detail)
            except subprocess.TimeoutExpired:
                return MutantResult(mutant=mutant, status="timeout", detail=f">{timeout}s")
            finally:
                shutil.rmtree(m_dir, ignore_errors=True)

        results: list[MutantResult] = []
        with ThreadPoolExecutor(max_workers=max(1, jobs)) as pool:
            futures = [pool.submit(eval_one, m) for m in mutants]
            for fut in as_completed(futures):
                results.append(fut.result())
        results.sort(key=lambda r: r.mutant.index)
        return results


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", help="Allowlisted target name.")
    parser.add_argument("--file", type=Path, help="Target .hirsel file to mutate.")
    parser.add_argument("--package", type=Path, help="Package directory containing hirsel.hcfg.")
    parser.add_argument("--compiler", type=Path, help="Path to the hirsel compiler binary.")
    parser.add_argument("--exact", action="append", default=[], help="Exact law name to run (repeatable).")
    parser.add_argument("--filter", dest="filter_text", help="Substring filter for hirsel test.")
    parser.add_argument("--fn", action="append", default=[], help="Restrict mutation to named function(s).")
    parser.add_argument("-j", "--jobs", type=int, default=2, help="Parallel workers (default: 2).")
    parser.add_argument("--timeout", type=int, default=60, help="Per-mutant timeout in seconds.")
    parser.add_argument("--list", action="store_true", help="List generated mutants without running.")
    parser.add_argument("--json", type=Path, dest="json_out", help="Write JSON report to this path.")
    parser.add_argument("--enforce", action="store_true", help="Exit non-zero if any mutant survives.")
    args = parser.parse_args(argv)

    if args.target:
        if args.target not in TARGETS_BY_NAME:
            raise SystemExit(f"hirsel_mutants: unknown target {args.target!r}")
        spec = TARGETS_BY_NAME[args.target]
        target_file = ROOT / spec.file
        package_dir = ROOT / spec.package
        exact = tuple(args.exact) or spec.exact
        functions = tuple(args.fn) or spec.functions
    else:
        if not args.file:
            parser.error("pass --target or --file")
        target_file = args.file if args.file.is_absolute() else ROOT / args.file
        package_dir = (
            (args.package if args.package.is_absolute() else ROOT / args.package)
            if args.package
            else target_file.parent
        )
        exact = tuple(args.exact)
        functions = tuple(args.fn)

    mutants = generate_mutants(target_file.read_text(encoding="utf-8"), functions=functions)
    if args.list:
        for m in mutants:
            print(f"#{m.index:03d} [{m.kind}] L{m.line}: {m.description}")
        print(f"total: {len(mutants)} mutants")
        return 0

    if not args.compiler:
        parser.error("pass --compiler to execute mutants (or --list)")
    results = run_campaign(
        compiler=args.compiler.resolve(),
        target_file=target_file,
        package_dir=package_dir,
        exact=exact,
        filter_text=args.filter_text,
        functions=functions,
        jobs=args.jobs,
        timeout=args.timeout,
    )
    killed = sum(r.status == "killed" for r in results)
    timeout_n = sum(r.status == "timeout" for r in results)
    survived = [r for r in results if r.status == "survived"]
    unviable = sum(r.status == "unviable" for r in results)
    tested = killed + timeout_n + len(survived)
    rate = 100.0 * (killed + timeout_n) / tested if tested else 0.0
    print(
        f"{target_file.name}: killed={killed} timeout={timeout_n} survived={len(survived)} "
        f"unviable={unviable} total={len(results)} kill_rate={rate:.1f}%",
        flush=True,
    )
    for r in survived:
        print(f"  SURVIVED #{r.mutant.index:03d} [{r.mutant.kind}] L{r.mutant.line}: {r.mutant.description}", flush=True)
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(
            json.dumps(
                {
                    "file": str(target_file),
                    "killed": killed,
                    "timeout": timeout_n,
                    "survived": len(survived),
                    "unviable": unviable,
                    "total": len(results),
                    "kill_rate": round(rate, 2),
                    "mutants": [
                        {
                            "index": r.mutant.index,
                            "kind": r.mutant.kind,
                            "line": r.mutant.line,
                            "description": r.mutant.description,
                            "status": r.status,
                            "detail": r.detail,
                        }
                        for r in results
                    ],
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
    return 1 if (args.enforce and survived) else 0


if __name__ == "__main__":
    raise SystemExit(main())
