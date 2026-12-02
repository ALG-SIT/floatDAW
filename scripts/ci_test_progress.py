"""Expose libtest's unterminated current-test line in line-oriented CI logs."""
import argparse
import os
import queue
import subprocess
import sys
import threading
import time


def _read_stream(fd, out_queue):
    try:
        while True:
            data = os.read(fd, 65536)
            if not data:
                break
            out_queue.put(data)
    finally:
        out_queue.put(None)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--interval', type=float, default=60)
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.interval <= 0 or not args.command:
        parser.error('positive interval and command required')
    child = subprocess.Popen(args.command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    assert child.stdout is not None
    chunks = queue.Queue()
    reader = threading.Thread(
        target=_read_stream,
        args=(child.stdout.fileno(), chunks),
        daemon=True,
    )
    reader.start()
    pending = b''
    next_report = time.monotonic() + args.interval
    while True:
        timeout = max(0.0, next_report - time.monotonic())
        try:
            data = chunks.get(timeout=timeout)
        except queue.Empty:
            data = b''
        if data is None:
            break
        if data:
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
            pending = (pending + data).rsplit(b'\n', 1)[-1][-1024:]
        if time.monotonic() >= next_report:
            if pending:
                sys.stdout.buffer.write(b'\n[ci-progress] ' + pending + b'\n')
                sys.stdout.buffer.flush()
            next_report = time.monotonic() + args.interval
    reader.join(timeout=1)
    result = child.wait()
    return result if result >= 0 else 128 - result


if __name__ == '__main__':
    sys.exit(main())
