#!/usr/bin/env python3
"""macOS real-project benchmark; pass ONLY a disposable project copy."""
import platform
from engine_bench import parser, run

if __name__ == "__main__":
    if platform.system() != "Darwin":
        raise SystemExit("Real-project qualification is currently macOS only")
    run(parser(__doc__, synthetic=False).parse_args(), synthetic=False)
