# Headless audio lab

`float-audio-lab` drives the same CommandBus, Engine Service thread, compiled graph, and RT
processor as the desktop app without opening a window. Its JSON output is intended for coding
agents and CI diagnostics.

```bash
cargo run -p float-tools --bin float-audio-lab -- create --project /tmp/check.floatproj
cargo run -p float-tools --bin float-audio-lab -- import --project /tmp/check.floatproj --audio ./source.wav
cargo run --release -p float-tools --bin float-audio-lab -- run \
  --project /tmp/check.floatproj \
  --duration-ms 5000 --block-size 128 \
  --plugin builtin:float.reverb --parameter room_size --from 0.1 --to 0.9 --steps 120 \
  --output-wav /tmp/check-output.wav --report-json /tmp/check-report.json --fail-on-xrun
```

The report includes callback processing percentiles and deadline misses, command latency,
non-finite output, RMS/peak, adjacent-sample discontinuities, and graph publication counters.
Use a release build for performance conclusions. The null backend is paced in real time but does
not require an audio device, so the output WAV is the exact stream produced by the RT callback.
