#!/usr/bin/env python3
"""Measure a prebuilt release test binary; never starts Cargo or changes user data."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys

TEST = "service::offline_batch_service_tests::offline_batch_release_benchmark"


def extract_record(output):
    records = [json.loads(line.split("OFFLINE_BENCH ", 1)[1])
               for line in output.splitlines() if "OFFLINE_BENCH " in line]
    if len(records) != 1:
        raise ValueError(f"expected exactly one measured record, got {len(records)}")
    record = records[0]
    if record["seconds"] <= 0 or not 1 <= record["peak_active_items"] <= record["workers"]:
        raise ValueError("invalid measured time/concurrency")
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test-bin", required=True, type=Path,
                        help="prebuilt float-engine --release --lib test executable")
    parser.add_argument("--output", required=True, type=Path, help="new evidence directory")
    parser.add_argument("--repetitions", type=int, default=5)
    args = parser.parse_args()
    if args.repetitions < 3:
        parser.error("at least three repetitions are required")
    binary = args.test_bin.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    binary_sha256 = hashlib.sha256(binary.read_bytes()).hexdigest()
    listing = subprocess.run([str(binary), "--list"], capture_output=True, text=True, check=True)
    if TEST not in listing.stdout:
        raise RuntimeError("binary does not contain the benchmark fixture")
    records = []
    with (args.output / "samples.jsonl").open("x") as evidence:
        for kind in ("analysis", "stems"):
            for tracks in (8, 32):
                for phase in ("cold", "warm"):
                    for repetition in range(args.repetitions):
                        # Alternate pair order so a consistent thermal/order bias
                        # does not always favor the two-worker path.
                        order = (1, 2) if repetition % 2 == 0 else (2, 1)
                        for workers in order:
                            env = dict(os.environ, FLOAT_BENCH_TRACKS=str(tracks),
                                       FLOAT_BENCH_WORKERS=str(workers), FLOAT_BENCH_PHASE=phase,
                                       FLOAT_BENCH_KIND=kind)
                            command = [str(binary), TEST, "--exact", "--ignored", "--nocapture", "--test-threads=1"]
                            result = subprocess.run(command, env=env, text=True,
                                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                            log = args.output / f"{kind}-{tracks}-{phase}-{repetition}-{workers}.log"
                            log.write_text(result.stdout)
                            if result.returncode:
                                raise RuntimeError(f"measurement failed with exit {result.returncode}: {log}")
                            record = extract_record(result.stdout)
                            expected = {"kind": kind, "source_tracks": tracks, "phase": phase, "workers": workers,
                                        "sample_rate": 48000, "start_sample": 48000, "end_sample": 384000}
                            if any(record.get(key) != value for key, value in expected.items()):
                                raise RuntimeError(f"fixture parameters differ: {log}")
                            record.update(repetition=repetition, binary_sha256=binary_sha256,
                                          baseline="same-release-serial-vs-parallel", command=command)
                            evidence.write(json.dumps(record) + "\n")
                            evidence.flush()
                            records.append(record)
    summary = []
    for kind in ("analysis", "stems"):
        for tracks in (8, 32):
            for phase in ("cold", "warm"):
                values = {workers: [r["seconds"] for r in records if
                          (r["kind"], r["source_tracks"], r["phase"], r["workers"]) ==
                          (kind, tracks, phase, workers)] for workers in (1, 2)}
                serial, parallel = (statistics.median(values[workers]) for workers in (1, 2))
                selected = [r for r in records if
                            (r["kind"], r["source_tracks"], r["phase"]) == (kind, tracks, phase)]
                digests = {r["output_blake3"] for r in selected}
                if len(digests) != 1:
                    raise RuntimeError(f"serial/parallel output mismatch: {kind}/{tracks}/{phase}")
                summary.append(dict(kind=kind, source_tracks=tracks, phase=phase,
                                    output_equivalent=True, output_blake3=next(iter(digests)),
                                    peak_active_items={str(w): max(r["peak_active_items"] for r in selected
                                                                  if r["workers"] == w) for w in (1, 2)},
                                    repetitions=args.repetitions, serial_median_seconds=serial,
                                    parallel_median_seconds=parallel, speedup=serial / parallel))
    (args.output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
