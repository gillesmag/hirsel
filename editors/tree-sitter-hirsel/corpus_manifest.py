"""Shared documentation and source inventory for editor grammar checks."""

from pathlib import Path

REGISTRY = "docs/gated-documents.txt"
RENDERED = "rendered:"
SPEC_DIR = Path("docs/spec")
STD_API_DIR = Path("core/std/api")
DOC_GATES = frozenset({"fences", "fences-std", "commands"})


def registry_doc_paths(root: Path) -> set[str]:
    """Return repo-relative Markdown paths gated for fences or commands in docs/gated-documents.txt."""
    manifest = root / REGISTRY
    if not manifest.is_file():
        return set()
    entries = set()
    for line in manifest.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        path, _, rest = line.partition(" ")
        if path.startswith(RENDERED) or rest.startswith("exempt:"):
            continue
        gates = rest.split()
        if any(gate in DOC_GATES for gate in gates):
            entries.add(path)
    return entries


def is_doc_path(root: Path, rel: str, gated: set[str] | None = None) -> bool:
    """Whether repo-relative `rel` is a Markdown document covered by the editor corpus."""
    file = Path(rel)
    if file.suffix != ".md":
        return False
    if file.parent == SPEC_DIR or file.is_relative_to(STD_API_DIR):
        return True
    if gated is None:
        gated = registry_doc_paths(root)
    return rel in gated


def is_editor_input(root: Path, rel: str, gated: set[str] | None = None) -> bool:
    """Whether repo-relative `rel` is checked by the editor grammar corpus."""
    file = Path(rel)
    if file.suffix == ".hcfg":
        return True
    if file.suffix == ".hirsel" and file.is_relative_to(Path("core")):
        return True
    return is_doc_path(root, rel, gated)


def corpus_doc_paths(root: Path) -> list[Path]:
    """Return all Markdown documents in the full editor corpus in deterministic order."""
    docs: dict[str, Path] = {}
    spec = root / SPEC_DIR
    if spec.is_dir():
        for path in sorted(spec.glob("*.md")):
            docs[path.relative_to(root).as_posix()] = path
    std_api = root / STD_API_DIR
    if std_api.is_dir():
        for path in sorted(std_api.rglob("*.md")):
            docs[path.relative_to(root).as_posix()] = path
    for rel in sorted(registry_doc_paths(root)):
        path = root / rel
        if not path.is_file():
            raise ValueError(f"{REGISTRY}: {rel} does not exist")
        docs[rel] = path
    return [docs[rel] for rel in sorted(docs)]


def select_corpus_docs(root: Path, paths: list[Path] | None) -> list[Path]:
    """Return full corpus Markdown paths, or the subset of `paths` in the corpus."""
    if paths is None:
        return corpus_doc_paths(root)
    gated = registry_doc_paths(root)
    selected = []
    for path in paths:
        try:
            rel = path.relative_to(root).as_posix()
        except ValueError:
            continue
        if is_doc_path(root, rel, gated):
            selected.append(path)
    return selected
