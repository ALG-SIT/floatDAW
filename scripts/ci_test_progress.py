"""Expose libtest's unterminated current-test line in line-oriented CI logs."""
import argparse
import os
import selectors
import subprocess
import sys
import time


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--interval', type=float, default=60)
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.interval <= 0 or not args.command:
        parser.error('positive interval and command required')
    child = subprocess.Popen(args.command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    assert child.stdout is not None
    selector = selectors.DefaultSelector()
    selector.register(child.stdout, selectors.EVENT_READ)
    pending = b''
    next_report = time.monotonic() + args.interval
    while selector.get_map():
        events = selector.select(max(0, next_report - time.monotonic()))
        for key, _ in events:
            data = os.read(key.fd, 65536)
            if not data:
                selector.unregister(key.fileobj)
                break
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
            pending = (pending + data).rsplit(b'\n', 1)[-1][-1024:]
        if time.monotonic() >= next_report:
            if pending:
                sys.stdout.buffer.write(b'\n[ci-progress] ' + pending + b'\n')
                sys.stdout.buffer.flush()
            next_report = time.monotonic() + args.interval
    result = child.wait()
    return result if result >= 0 else 128 - result


if __name__ == '__main__':
    sys.exit(main())
