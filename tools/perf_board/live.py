"""Publish PERF.md and import standalone correctness receipts."""

import json
from pathlib import Path

from perf_board import wire
from perf_board.catalog import Catalog
from perf_board.render import publish
from perf_board.store import Store
from perf_board.vopr_status import ingest


def vopr_receipts(store, receipts):
    with Path(receipts).open("rb") as source:
        ingest(store, (wire.decode(line) for line in source if line.endswith(b"\n")), "vopr/nightly")


def publish_live(state, *, wait=True, only_if_dirty=False):
    state = Path(state)
    file = state / "publication.json"
    if not file.is_file():
        return
    settings = json.loads(file.read_text())
    store = Store(state)
    if only_if_dirty and not store.publication_pending(settings["page"]):
        return
    publish(store, Catalog.load(state / "catalog.json"), settings["page"], wait=wait)
