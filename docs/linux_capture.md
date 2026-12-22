# Linuxでの録音停止の検証

ALSA経由の入力には一時停止できないPCMもある。CPALが `UnsupportedOperation` を返す場合、停止時に入力ストリームを破棄し、入力ワーカーの終了を待つ。次のテイクは新しいストリームを開く。同じストリームの再開には対応しない。他の停止エラーは呼び出し元に返す。録音中の入力エラーや欠落を成功扱いにはしない。入力ストリームの `StreamError` が起きた場合もテイクはコミットせず部分WAVとメタデータ証跡を残すが、真のメタデータ異常（`metadata fault`）とは区別し（種別はロック不要の `AtomicU8` で保持するため、ロックのpoisonでテイクがコミットされることはない。録音中に起きた入力エラーはUIには停止時にのみ表示される）、`AudioErrorKind` に応じた原因を返す（CPALが `Xrun` を報告した場合は入力オーバーランとして伝え、原因不明の `Backend` はオーバーランと断定しない）。

## 仮想入力での回帰試験

物理デバイスや通常のユーザーセッションに接続しない隔離環境を使う。PipeWire、WirePlumber、pipewire-pulseを起動し、ALSAのpulseプラグインを入れ、専用HOMEの `.asoundrc` に `pcm.!default { type pulse }` を定義する。

```sh
pactl load-module module-null-sink sink_name=qa rate=48000 channels=2
pactl set-default-sink qa
pactl set-default-source qa.monitor
FLOAT_TEST_VIRTUAL_INPUT=1 cargo test --locked -p float-engine --lib stop_nonpausable_input -- --ignored
```

この試験は実際にデフォルト入力を開く。上記の隔離環境でのみ実行し、対象が一時停止非対応であることを確認する。コールバックの実行、停止時の解放、再停止、解放後の再開拒否を検査する。

アプリでも `paplay` からステレオのテスト音を送り、`alsa:default` を選んで録音・停止を2回行う。テイクごとにクリップが増え、WAVに信号があること、`capture_gaps` と `dropped_samples` を確認する。出力側のxrun数と入力側の欠落は区別する。
