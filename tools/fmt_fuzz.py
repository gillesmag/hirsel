#!/usr/bin/env python3
"""Generate valid Hirsel modules with numbered comments and check formatter invariants."""

import random
import re

from frontend_fuzz import Failure, campaign, run_cli


def expression(rng, depth):
    if depth == 0:
        return rng.choice(("x", "y", f"{rng.randrange(64)}u64"))

    def sub():
        return expression(rng, depth - 1)

    trailing = rng.choice(("", ",~"))
    match rng.randrange(10):
        case 0:
            op = rng.choice(("+", "-", "*"))
            return f"({sub()} {op}~ {sub()})"
        case 1:
            return f"add(~{sub()},~ {sub()}{trailing})"
        case 2:
            return f"if x <~ y {{~ {sub()} ~}} else {{~ {sub()} ~}}"
        case 3:
            return (
                f"if x ==~ 0u64 {{~ {sub()} ~}} else~ "
                f"if y ==~ 0u64 {{~ {sub()} ~}} else {{~ {sub()} ~}}"
            )
        case 4:
            return (
                f"match Some(~{sub()}) {{~ "
                f"Some(n) if n >~ 0u64 =>~ n,~ "
                f"Some(n) =>~ {sub()},~ "
                f"None =>~ {sub()},~ }}"
            )
        case 5:
            return f"Pair(~left: {sub()},~ right: {sub()}{trailing})~.~left"
        case 6:
            return f"(~{sub()},~ {sub()}{trailing}).0"
        case 7:
            return f"[~{sub()},~ {sub()}{trailing}][0]"
        case 8:
            return (
                f"(scoped fn(~a: u64,~ b: u64{trailing})~ ->~ u64 "
                f"{{~ a +~ b ~}})(~{sub()},~ {sub()}{trailing})"
            )
        case _:
            return (
                f"{{~ let mut n = {sub()}~\n"
                f" while n <~ 1u64 {{~ n = n +~ 1u64 ~}}~\n"
                f" n +~ {sub()} ~}}"
            )


def generate(seed):
    rng = random.Random(seed)
    wide = "w" * rng.choice((4, 16, 48))
    trailing = rng.choice(("", ",~"))
    items = [
        f"type Pair {{~ left: u64,~ right: u64{trailing} }}",
        f"pub type Boxed[~ T:~ send{trailing} ]:~ send {{~ value: T{trailing} }}",
        (
            f"pub type Action =~ Empty~ |~ One(~u64{trailing})~ |~ "
            f"Named(~{wide}_left: u64,~ {wide}_right: u64{trailing})"
        ),
        f"fn pick[~T{trailing}](~a: T,~ b: T{trailing})~ ->~ T {{~ a ~}}",
        f"fn add(~a: u64,~ b: u64{trailing})~ ->~ u64 {{~ a +~ b ~}}",
        'const MESSAGE: String = "brackets [ ] and // inside a string"',
        'const RAW: String = r#"raw string with // inside"#',
    ]
    for index in range(rng.randint(1, 4)):
        pad = rng.choice(("", "_" + "k" * rng.randint(24, 52)))
        name = f"sample_{index}_{rng.randrange(10**rng.randint(2, 12))}{pad}"
        body = expression(rng, rng.randint(1, 4))
        doc = "/// generated sample\n~" if rng.random() < 0.35 else ""
        items.append(f"{doc}pub fn {name}(~x: u64,~ y: u64{trailing})~ ->~ u64 {{~ {body} ~}}")
    # These grammar productions mark token boundaries where a line break is legal.
    parts = ("~" + "\n~".join(items) + "\n~").split("~")
    gaps = range(1, len(parts))
    density = rng.choice((0.05, 0.2, 0.5, 0.9))
    selected = {i for i in gaps if rng.random() < density} or {rng.choice(gaps)}
    source = parts[0]
    number = 0
    for i, part in enumerate(parts[1:], 1):
        if i in selected:
            repeat = 2 if rng.random() < 0.15 else 1
            for _ in range(repeat):
                source += f" // c{number}\n"
                number += 1
        source += part
    return source


def formatted(compiler, source, phase):
    result = run_cli(compiler, "fmt", "--stdin", source=source)
    if result.returncode:
        raise Failure(phase, result.stderr.decode(errors="replace").strip())
    return result.stdout


def numbered_comments(source):
    return re.findall(rb"// c[0-9]+[^\r\n]*", source)


def check(args, case):
    original = case.encode()
    first = formatted(args.compiler, original, "format_refused")
    if numbered_comments(first) != numbered_comments(original):
        raise Failure("comment_preservation", "numbered comments were dropped, duplicated, or reordered")
    second = formatted(args.compiler, first, "reparse_refused")
    if second != first:
        raise Failure("non_idempotent", "formatting twice changed the output")


if __name__ == "__main__":
    raise SystemExit(campaign(__doc__, generate, check))
