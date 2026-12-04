"""Cleanse the two temporary secrets in AWS-LC 0.47.0's HPKE key schedule."""

import hashlib
from pathlib import Path
import sys


def main(crate: Path) -> None:
    hpke = crate / "aws-lc/crypto/hpke/hpke.c"
    original = hpke.read_bytes()
    if hashlib.sha256(original).hexdigest() != "2a934ded55ea10815d6f5609696232957a8954973974936e3163489b7632ca87":
        raise SystemExit("AWS-LC HPKE source changed. Recheck key-schedule cleanup.")
    text = original.decode("utf-8")
    start = text.index('  // secret = LabeledExtract(shared_secret, "secret", psk)')
    exporter = text.index('  // exporter_secret = LabeledExpand', start)
    end = text.index("\n}\n", exporter)
    schedule = text[start:exporter].replace("    return 0;", "    goto out;")
    schedule = schedule.replace("  uint8_t key[EVP_AEAD_MAX_KEY_LENGTH];\n", "")
    cleanup = """  // exporter_secret = LabeledExpand(secret, "exp", key_schedule_context, Nh)
  ok = hpke_labeled_expand(hkdf_md, ctx->exporter_secret, EVP_MD_size(hkdf_md),
                           secret, secret_len, suite_id, sizeof(suite_id),
                           "exp", context, context_len);

out:
  OPENSSL_cleanse(key, sizeof(key));
  OPENSSL_cleanse(secret, sizeof(secret));
  return ok;"""
    hpke.unlink()
    hpke.write_text(
        text[:start] + "  int ok = 0;\n  uint8_t key[EVP_AEAD_MAX_KEY_LENGTH];\n"
        + schedule + cleanup + text[end:],
        encoding="utf-8",
    )


if __name__ == "__main__":
    main(Path(sys.argv[1]))
