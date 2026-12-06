#!/usr/bin/env python3
"""Check the shared main-push or heavy qualification results."""

import json
import os

from gate import check


def required(heavy: bool) -> list[str]:
    jobs = ["static", "clippy", "test_no_default", "test", "docs", "catalogs", "security", "copies-stress"]
    # Heavy runs the nightly-toolchain udeps check; main pushes run machete.
    jobs.append("unused-deps" if heavy else "machete")
    return jobs


if __name__ == "__main__":
    check(json.loads(os.environ["NEEDS"]), required(os.environ["HEAVY"] == "true"))
