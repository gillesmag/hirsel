"""FD role enumeration and --hirsel-wake-phases measurement for place-density."""
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import math
import os
from pathlib import Path
import re
import statistics
import threading

WAKE_PHASES_ORDER = (
    "child_start",
    "pool_adopted",
    "image_slot_selected",
    "activation_bound",
    "store_open_start",
    "store_manifest_decoded",
    "store_journal_replay_done",
    "front_registered",
    "first_dispatch",
)
_JOURNAL_RE = re.compile(r"^j-\d+$")
_JOURNAL_END_RE = re.compile(r"^j-\d+\.end$")
_PACK_RE = re.compile(r"^p-\d+$")


def _socket_tables(pid):
    proc = Path(f"/proc/{pid}/net")
    unix = {}
    inet = {}
    try:
        for line in (proc / "unix").read_text().splitlines()[1:]:
            parts = line.split()
            if len(parts) < 7:
                continue
            sock_type, state, inode = parts[4], parts[5], parts[6]
            path = parts[7] if len(parts) > 7 else ""
            unix[inode] = (sock_type, state, path)
    except OSError:
        pass
    for proto in ("tcp", "tcp6", "udp", "udp6"):
        try:
            for line in (proc / proto).read_text().splitlines()[1:]:
                parts = line.split()
                if len(parts) < 10:
                    continue
                local_port = int(parts[1].split(":")[1], 16)
                state = parts[3]
                inode = parts[9]
                inet[inode] = (proto, state, local_port)
        except OSError:
            pass
    return unix, inet


def _fdinfo_fields(pid, fd_num):
    info = {}
    try:
        for line in Path(f"/proc/{pid}/fdinfo/{fd_num}").read_text().splitlines():
            if ":" in line:
                key, value = line.split(":", 1)
                info.setdefault(key.strip(), []).append(value.strip())
    except OSError:
        pass
    return info


def _classify_store_member(name):
    if name == "LOCK":
        return "store_lock"
    if name == "SCRUB":
        return "store_scrub"
    if name.startswith("MANIFEST"):
        return "store_manifest"
    if _JOURNAL_RE.match(name):
        return "store_journal"
    if _JOURNAL_END_RE.match(name):
        return "store_journal_end"
    if _PACK_RE.match(name):
        return "store_pack"
    return f"store_file:{name}"


def enumerate_fd_roles(pid, work, state, launcher_pid):
    fd_dir = Path(f"/proc/{pid}/fd")
    entries = []
    for entry in sorted(fd_dir.iterdir(), key=lambda p: int(p.name)):
        fd_num = int(entry.name)
        target = os.readlink(entry)
        entries.append((fd_num, target))
    pipe_counts = Counter(target for _, target in entries if target.startswith("pipe:["))
    unix_socks, inet_socks = _socket_tables(pid)
    work_str = str(work.resolve())
    live_str = str((work / "live").resolve())
    state_str = str(state.resolve())
    roles = Counter()
    specimen = []
    for fd_num, target in entries:
        info = _fdinfo_fields(pid, fd_num)
        flags = info.get("flags", [""])[0]
        if target == "/dev/null":
            role = "stdio_dev_null" if fd_num in (0, 1, 2) else "dev_null"
        elif target == "anon_inode:[eventpoll]":
            tfds = len(info.get("tfd", ()))
            role = "reactor_epoll" if tfds > 0 else "epoll_empty"
        elif target == "anon_inode:[eventfd]":
            role = "eventfd"
        elif target == "anon_inode:[timerfd]":
            role = "timerfd"
        elif target == "anon_inode:[signalfd]":
            role = "signalfd"
        elif target == "anon_inode:[pidfd]":
            watched = info.get("Pid", [""])[0]
            role = "pidfd_launcher" if watched == str(launcher_pid) else "pidfd"
        elif target == "anon_inode:[io_uring]":
            role = "io_uring"
        elif target.startswith("anon_inode:"):
            role = f"anon_inode:{target.split(':', 1)[1].strip('[]')}"
        elif target.startswith("pipe:["):
            role = "pipe_self_wake" if pipe_counts[target] >= 2 else "pipe_external"
        elif target.startswith("socket:["):
            inode = target[len("socket:["):-1]
            if inode in inet_socks:
                proto, sock_state, _port = inet_socks[inode]
                role = f"{proto}_listen" if proto.startswith("tcp") and sock_state == "0A" else f"{proto}_socket"
            elif inode in unix_socks:
                sock_type, sock_state, sock_path = unix_socks[inode]
                if fd_num == 4:
                    role = "unix_launcher_control"
                elif fd_num == 7:
                    role = "unix_front_session"
                elif sock_path:
                    role = "unix_named_socket"
                elif sock_type == "0001" and sock_state == "03":
                    role = "unix_stream_connected"
                elif sock_type == "0002":
                    role = "unix_dgram"
                else:
                    role = f"unix_socket_t{sock_type}_s{sock_state}"
            else:
                role = "socket_other"
        elif target.startswith("/memfd:"):
            role = "memfd"
        elif target.startswith("/"):
            clean = target.removesuffix(" (deleted)")
            name = Path(clean).name
            if clean == live_str:
                role = "store_dir"
            elif clean.startswith(live_str + "/"):
                role = _classify_store_member(name)
            elif clean.startswith(state_str + "/"):
                if "/scratch" in clean:
                    role = "scratch_dir" if Path(clean).is_dir() else "scratch_file"
                elif "/images" in clean or "/objects" in clean:
                    role = "verified_image_fd"
                else:
                    role = "host_state_file"
            elif clean == work_str:
                role = "place_workdir"
            elif clean.startswith(work_str + "/"):
                rel = Path(clean).relative_to(work_str).parts
                if len(rel) == 2 and rel[1] == "live":
                    role = "store_dir"
                elif len(rel) == 3 and rel[1] == "live":
                    role = _classify_store_member(rel[2])
                elif name.endswith(".log"):
                    role = "stdio_log"
                else:
                    role = f"place_file:{Path(clean).relative_to(work_str)}"
            elif clean.startswith("/dev/"):
                role = f"dev:{name}"
            else:
                role = f"file:{name}"
        else:
            role = f"other:{target.split(':', 1)[0]}"
        roles[role] += 1
        specimen.append({"fd": fd_num, "role": role, "target": target, "flags": flags})
    assert sum(roles.values()) == len(entries), (roles, entries)
    return dict(sorted(roles.items())), specimen


def _pct(sorted_values, pct):
    if not sorted_values:
        return None
    if pct == 0.5:
        return statistics.median(sorted_values)
    return sorted_values[max(0, math.ceil(len(sorted_values) * pct) - 1)]


def parse_wake_phases(log_path):
    by_pid = {}
    by_group = {}
    launcher_events = []
    if not log_path.is_file():
        return by_pid, by_group, launcher_events
    for line in log_path.read_text().splitlines():
        parts = line.split()
        if not parts:
            continue
        kind = parts[0]
        if kind not in ("hirsel-wake-phase", "hirsel-store-open"):
            continue
        fields = dict(item.split("=", 1) for item in parts[1:] if "=" in item)
        ts_ns = int(fields["ts_ns"])
        pid = int(fields["pid"])
        mode = fields.get("mode", "")
        group = fields.get("group", "-")
        gen = int(fields.get("gen", "0"))
        if mode == "launcher" or fields.get("phase") == "launcher_start_order":
            launcher_events.append({
                "kind": kind,
                "ts_ns": ts_ns,
                "pid": pid,
                "group": group,
                "gen": gen,
                "phase": fields.get("phase"),
            })
            if group != "-":
                g_entry = by_group.setdefault(group, {
                    "pid": pid, "mode": mode, "group": group, "gen": gen,
                    "store": fields.get("store", "-"), "phases_ns": {}, "store_open": None,
                })
                g_entry["phases_ns"].setdefault(fields["phase"], ts_ns)
            continue
        for table, key in ((by_pid, pid), (by_group, group)) if group != "-" else ((by_pid, pid),):
            entry = table.setdefault(key, {
                "pid": pid,
                "mode": mode,
                "group": group,
                "gen": gen,
                "store": fields.get("store", "-"),
                "phases_ns": {},
                "store_open": None,
            })
            entry["pid"] = pid
            entry["mode"] = mode
            entry["gen"] = gen
            if fields.get("store", "-") != "-":
                entry["store"] = fields["store"]
            if kind == "hirsel-wake-phase":
                entry["phases_ns"].setdefault(fields["phase"], ts_ns)
            elif kind == "hirsel-store-open":
                entry["store_open"] = {
                    "ts_ns": ts_ns,
                    "segments_replayed": int(fields["segments_replayed"]),
                    "frames_replayed": int(fields["frames_replayed"]),
                    "sweep_entries": int(fields["sweep_entries"]),
                }
    return by_pid, by_group, launcher_events


def _summarize_us(series):
    out = {}
    for key, vals in series.items():
        if vals:
            s = sorted(vals)
            out[key] = {
                "p50_us": round(_pct(s, 0.5), 3),
                "p90_us": round(_pct(s, 0.9), 3),
                "count": len(s),
            }
    return out


def _collect_serial_stats(records, *, include_fork=False):
    phases_from_start = {phase: [] for phase in (*WAKE_PHASES_ORDER, "ready_response")}
    phases_from_fork = {phase: [] for phase in (*WAKE_PHASES_ORDER, "ready_response")}
    delta_pairs = [
        ("fork", "child_start") if include_fork else ("launcher_start_order", "child_start"),
        *zip(WAKE_PHASES_ORDER, WAKE_PHASES_ORDER[1:]),
        ("first_dispatch", "ready_response"),
    ]
    phase_deltas = {f"{a}_to_{b}": [] for a, b in delta_pairs}
    for ts in records:
        t_start = ts.get("child_start")
        t_fork = ts.get("fork")
        for phase in (*WAKE_PHASES_ORDER, "ready_response"):
            if phase in ts:
                if t_start is not None:
                    phases_from_start[phase].append((ts[phase] - t_start) / 1e3)
                if include_fork and t_fork is not None:
                    phases_from_fork[phase].append((ts[phase] - t_fork) / 1e3)
        for a, b in delta_pairs:
            if a in ts and b in ts:
                phase_deltas[f"{a}_to_{b}"].append((ts[b] - ts[a]) / 1e3)
    result = {
        "from_child_start_us": _summarize_us(phases_from_start),
        "deltas_us": _summarize_us(phase_deltas),
    }
    if include_fork:
        result["from_fork_us"] = _summarize_us(phases_from_fork)
    return result


def sample_wake_phases(
    compiler, state, addresses, digest, scratch,
    *, host_fn, served_children_fn, pack_host_pids_fn, record_forks_fn,
    fork_times_fn, ready_fn, wait_until_fn,
):
    places = len(addresses)
    serial_log = scratch / "wake-phases-serial.log"
    serial_trace = scratch / "forks-serial-phases.perf"
    with host_fn(compiler, state, scratch / "measure-wake-serial.log", measured=True,
                 places=places, wake_phases_log=serial_log) as launcher:
        if served_children_fn(launcher):
            raise RuntimeError("a Place is live before serial wake-phase probes")
        with record_forks_fn(launcher, serial_trace):
            serial_replies = {work: ready_fn(port) for work, port in addresses.items()}
        serial_children = served_children_fn(launcher)
        packed_mode = not serial_children and bool(pack_host_pids_fn(launcher))
        if not packed_mode and serial_children.keys() != addresses.keys():
            raise RuntimeError("serial wake-phase probes did not wake all Places")
        serial_forks = fork_times_fn(serial_trace, launcher) if not packed_mode else {}

        def serial_flushed():
            by_pid, by_group, _ = parse_wake_phases(serial_log)
            if packed_mode:
                ok = all(
                    work.name in by_group and "first_dispatch" in by_group[work.name]["phases_ns"]
                    for work in addresses
                )
                return by_group if ok else None
            ok = all(
                pid in by_pid and "first_dispatch" in by_pid[pid]["phases_ns"]
                for pid in serial_children.values()
            )
            return by_pid if ok else None

        serial_parsed = wait_until_fn(
            serial_flushed, "serial wake-phases did not flush for all Places", seconds=15
        )

    store_counters = {"segments_replayed": [], "frames_replayed": [], "sweep_entries": []}
    serial_records = []
    for work in sorted(addresses):
        entry = serial_parsed[work.name] if packed_mode else serial_parsed[serial_children[work]]
        ts = dict(entry["phases_ns"])
        _, ended, served = serial_replies[work]
        if served != digest:
            raise RuntimeError("serial wake-phase probe woke the wrong image")
        if not packed_mode:
            ts["fork"] = serial_forks[serial_children[work]]
        ts["ready_response"] = ended
        serial_records.append(ts)
        if entry["store_open"] is not None:
            for key in store_counters:
                store_counters[key].append(entry["store_open"][key])

    store_open_summary = {}
    for key, vals in store_counters.items():
        if vals:
            s = sorted(vals)
            store_open_summary[key] = {
                "min": s[0],
                "p50": _pct(s, 0.5),
                "p90": _pct(s, 0.9),
                "max": s[-1],
                "sum": sum(s),
                "count": len(s),
            }

    wake_phases_out = {
        "mode": "packed" if packed_mode else "dedicated",
        "places": places,
        **_collect_serial_stats(serial_records, include_fork=not packed_mode),
    }
    if packed_mode and len(serial_records) > 1:
        wake_phases_out["warm_pack_host"] = _collect_serial_stats(serial_records[1:], include_fork=False)
        wake_phases_out["cold_first"] = _collect_serial_stats(serial_records[:1], include_fork=False)

    # Pass B: synchronous 64-Place cold wake (Front registration vs first Store access)
    sync_log = scratch / "wake-phases-sync.log"
    with host_fn(compiler, state, scratch / "measure-wake-sync.log", measured=True,
                 places=places, wake_phases_log=sync_log) as launcher:
        if served_children_fn(launcher):
            raise RuntimeError("a Place is live before synchronous 64-Place wake")
        barrier = threading.Barrier(places)

        def wake_one(item):
            work, port = item
            barrier.wait(timeout=30)
            return work, ready_fn(port)

        with ThreadPoolExecutor(max_workers=places) as pool:
            sync_replies = dict(pool.map(wake_one, addresses.items()))
        sync_children = served_children_fn(launcher)
        sync_packed = not sync_children and bool(pack_host_pids_fn(launcher))
        if not sync_packed and sync_children.keys() != addresses.keys():
            raise RuntimeError("synchronous 64-Place wake did not wake all Places")

        def sync_flushed():
            by_pid, by_group, launcher_ev = parse_wake_phases(sync_log)
            if sync_packed:
                ok = all(
                    work.name in by_group and "first_dispatch" in by_group[work.name]["phases_ns"]
                    for work in addresses
                )
                return (by_group, launcher_ev) if ok else None
            ok = all(
                pid in by_pid and "first_dispatch" in by_pid[pid]["phases_ns"]
                for pid in sync_children.values()
            )
            return (by_pid, launcher_ev) if ok else None

        sync_parsed, sync_launcher_events = wait_until_fn(
            sync_flushed, "synchronous 64-Place wake did not flush for all Places", seconds=20
        )

    wave_t0_ns = min(started for started, _, _ in sync_replies.values())
    front_attached_by_group = {}
    for ev in sync_launcher_events:
        if ev["phase"] == "launcher_front_attached":
            front_attached_by_group.setdefault(ev["group"], ev["ts_ns"])

    per_place = []
    for work in sorted(addresses):
        entry = sync_parsed[work.name] if sync_packed else sync_parsed[sync_children[work]]
        ts = entry["phases_ns"]
        _, ended, served = sync_replies[work]
        if served != digest:
            raise RuntimeError("synchronous wake woke the wrong image")
        rel = lambda ns: round((ns - wave_t0_ns) / 1e6, 3) if ns is not None else None
        store_start = ts.get("store_open_start")
        store_decoded = ts.get("store_manifest_decoded")
        store_done = ts.get("store_journal_replay_done")
        front_reg = ts.get("front_registered")
        first_disp = ts.get("first_dispatch")
        front_attach = front_attached_by_group.get(work.name)
        per_place.append({
            "place": work.name,
            "pid": entry["pid"],
            "child_start_ms": rel(ts.get("child_start")),
            "store_open_start_ms": rel(store_start),
            "store_manifest_decoded_ms": rel(store_decoded),
            "store_journal_replay_done_ms": rel(store_done),
            "front_registered_ms": rel(front_reg),
            "launcher_front_attached_ms": rel(front_attach),
            "first_dispatch_ms": rel(first_disp),
            "ready_ms": rel(ended),
            "front_minus_store_open_ms": (
                round((front_reg - store_start) / 1e6, 3)
                if front_reg is not None and store_start is not None else None
            ),
            "front_minus_store_replay_done_ms": (
                round((front_reg - store_done) / 1e6, 3)
                if front_reg is not None and store_done is not None else None
            ),
            "store_open": entry["store_open"],
        })

    def sync_stat(field):
        vals = sorted(row[field] for row in per_place if row[field] is not None)
        if not vals:
            return None
        return {
            "min_ms": vals[0],
            "p50_ms": round(_pct(vals, 0.5), 3),
            "p90_ms": round(_pct(vals, 0.9), 3),
            "max_ms": vals[-1],
        }

    store_before_front = sum(
        1 for row in per_place
        if row["front_minus_store_open_ms"] is not None and row["front_minus_store_open_ms"] >= 0
    )
    front_before_store = sum(
        1 for row in per_place
        if row["front_minus_store_open_ms"] is not None and row["front_minus_store_open_ms"] < 0
    )
    sync_summary = {
        "mode": "packed" if sync_packed else "dedicated",
        "places": places,
        "total_wave_ms": max(row["ready_ms"] for row in per_place),
        "child_start": sync_stat("child_start_ms"),
        "store_open_start": sync_stat("store_open_start_ms"),
        "store_manifest_decoded": sync_stat("store_manifest_decoded_ms"),
        "store_journal_replay_done": sync_stat("store_journal_replay_done_ms"),
        "front_registered": sync_stat("front_registered_ms"),
        "launcher_front_attached": sync_stat("launcher_front_attached_ms"),
        "first_dispatch": sync_stat("first_dispatch_ms"),
        "ready": sync_stat("ready_ms"),
        "front_minus_store_open": sync_stat("front_minus_store_open_ms"),
        "front_minus_store_replay_done": sync_stat("front_minus_store_replay_done_ms"),
        "store_open_before_front_count": store_before_front,
        "front_before_store_open_count": front_before_store,
    }
    return {
        "wake_phases": wake_phases_out,
        "store_open": store_open_summary,
        "sync_wake_64": {
            "summary": sync_summary,
            "per_place": per_place,
        },
    }
