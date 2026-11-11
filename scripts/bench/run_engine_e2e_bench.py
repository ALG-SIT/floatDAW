#!/usr/bin/env python3
"""Synthetic headless engine benchmark (audio tracks + hosted deterministic effects)."""
from engine_bench import parser, run

if __name__ == "__main__":
    run(parser(__doc__, synthetic=True).parse_args(), synthetic=True)
