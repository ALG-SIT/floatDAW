# 画面を使わない音声検証

`float-audio-lab`は画面を開かずに、desktopと同じ`CommandBus`、エンジンサービススレッド、
コンパイル済みグラフ、RTプロセッサーを動かす。JSON出力は自動検証とCIの診断に使う。

```bash
cargo run -p float-tools --bin float-audio-lab -- create --project /tmp/check.floatproj
cargo run -p float-tools --bin float-audio-lab -- import --project /tmp/check.floatproj --audio ./source.wav
cargo run --release -p float-tools --bin float-audio-lab -- run \
  --project /tmp/check.floatproj \
  --duration-ms 5000 --block-size 128 \
  --plugin builtin:float.reverb --parameter room_size --from 0.1 --to 0.9 --steps 120 \
  --output-wav /tmp/check-output.wav --report-json /tmp/check-report.json --fail-on-xrun
```

レポートには、callback処理時間のpercentileとdeadline miss、Command latency、非有限出力、
RMS／peak、隣接sampleの不連続、グラフ公開回数を含む。性能評価にはrelease buildを使う。
null backendは実時間に合わせて進行するが、audio deviceを必要としない。そのため出力WAVには
RT callbackが生成した音声列がそのまま記録される。
