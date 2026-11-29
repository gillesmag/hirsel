"""What a receipt row measured, and when two rows measured the same thing."""
import re

ARTIFACT_HASHES = ("compiler_sha256", "runtime_archive_sha256")
CANDIDATE_HASHES = (*ARTIFACT_HASHES, "clang_sha256", "std_sha256", "workload_sources_sha256", "image_sha256")
# A row's identity is the workload and runner it measured plus the digests of what it ran. Build flags
# are not identity: a flag that changes the measured image changes image_sha256, and match_rows refuses
# an image that changed while every source digest stayed the same.
WORKLOAD_IDENTITY = ("suite", "mode", "argv", "affinity", "fixture_sha256")
IDENTITY = (*WORKLOAD_IDENTITY, *CANDIDATE_HASHES)


def verified_build(row):
    record = row.get("build_record")
    if not isinstance(record, dict) or record.get("accepted") is not True or record.get("linked") is not True:
        return False
    for field in (*CANDIDATE_HASHES, "manifest_sha256"):
        value = row.get(field)
        if not isinstance(value, str) or not re.fullmatch("[a-f0-9]{64}", value) or record.get(field) != value:
            return False
    return record.get("flags") == row["flags"]


def candidate_identity(row):
    return tuple(row[field] for field in CANDIDATE_HASHES)


def identity_value(row, field):
    # A compile row measures the compiler command itself, so its argv carries the build flags;
    # only the command it runs is identity.
    if field == "argv" and row["suite"] == "compile":
        return row["argv"][:len(row["argv"]) - len(row["flags"])]
    return row[field]


def match_rows(key, left, right):
    fields = [field for field in (*WORKLOAD_IDENTITY, "marker", "stdout")
              if identity_value(left, field) != identity_value(right, field)]
    if fields:
        raise ValueError(f"identity differs: {key}: {', '.join(fields)}")
    base_hashes = candidate_identity(left)
    candidate_hashes = candidate_identity(right)
    if left["image_sha256"] != right["image_sha256"] and all(
            left[field] == right[field] for field in CANDIDATE_HASHES if field != "image_sha256"):
        raise ValueError(f"identity differs: {key}: image_sha256")
    if base_hashes != candidate_hashes and not all(verified_build(row) for row in (left, right)):
        raise ValueError(f"{key} requires a verified build record for a candidate pair")
    if (left["suite"] != "compile" and left["std_sha256"] != right["std_sha256"]
            and left["compiler_sha256"] == right["compiler_sha256"]
            and any({"--image", "--source-std"}.isdisjoint(row["flags"]) for row in (left, right))):
        raise ValueError(f"{key}: changed std with one compiler requires --whole-std on both builds "
                         "or --source-std on both native commands")
    return base_hashes, candidate_hashes
