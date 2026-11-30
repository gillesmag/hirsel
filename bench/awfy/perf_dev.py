"""hirsel dev producer using the checked activation probes."""
import importlib.util
import os

from bench_cpus import sibling_cpus, smt_activity
import build
from perf_canary_feed import metrics_for, probe_values, specs
from perf_language import evidence
from perf_producer import row

PROBE = build.ROOT / "bench/perf-canary/probes.py"
ROWS = [spec for spec in specs() if spec["probe"] == "dev"]


def row_id(spec):
    return "compile/" + spec["id"]


def catalog():
    return {row_id(spec): row(("hirsel",), metrics_for(spec), spec) for spec in ROWS}


def dev_suite(producer, raw, provenance, bundle, cpu, pmu):
    spec = importlib.util.spec_from_file_location("compile_dev_probes", PROBE)
    probes = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(probes)
    probes.measurement_scope(cpu, pmu)
    env = probes.probe_env()
    binary = bundle / "dev-tools/edit-latency"
    pins = provenance("hirsel") | {"harness": build.sha256(PROBE), "toolchain": build.sha256(binary),
                                  "engine_image": build.sha256(bundle / "native-tools/hirsel"),
                                  "runtime": build.sha256(bundle / "dev-tools/runtime.a")}
    plan = {spec["id"]: spec for spec in ROWS}

    def qualified(observed):
        path = raw / (observed["id"].replace("/", "-") + ".json")
        spec = plan[observed["id"]]
        issue, values = None, None
        try:
            values = probe_values(spec, observed, probes.wire_result)
            work, links = observed["work"], observed["linker_exits"]
            if (spec["phase"] == "unchanged" and (work or links)
                    or spec["phase"] != "unchanged" and (not links or not work["native"]["linked"])):
                raise ValueError("hirsel dev work differs from its activation phase")
            observed = observed | {"relink_count": len(links),
                                   "product_cache": "empty" if spec["phase"] == "initial" else "reuse"}
        except (ValueError, KeyError) as error:
            issue = str(error)
        evidence(path, observed)
        if "measured_at" in observed:
            producer.sample(row_id(spec), "hirsel", pins, observed["started_at"], observed["measured_at"],
                            f"raw/{path.name}", values, reason=issue)
        else:
            producer.failed.append(f"{row_id(spec)}: {issue}")

    with smt_activity(sibling_cpus(os.sched_getaffinity(0)), "compile/dev"):
        probes.measure_rows(ROWS, bundle, raw / "probe-dev", env, cpu, pmu, emit=qualified)
