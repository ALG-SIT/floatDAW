# Stop後にAU音源が鳴り続ける不具合

## 結論

Perihelionのコピーで再現した。Stop後もAU音源の発音が続き、修正前は停止10秒後のマスターRMSが0.030720だった。修正後は停止3秒後からキャプチャ末尾まで、左右とも全サンプルが0になった。v0.2.0でも再現する既存不具合であり、0.3.0の起床通知の変更による退行ではない。

## 原因と修正

`RtProcessor::process_untapped`はStopでtimeline epochを進め、グラフへtimeline所有ノートの解放を要求する。`CompiledTrack::release_timeline_voices_for`は追跡済みノートにnote-offを送り、送信に成功するとホスト側の台帳から除く。

AU workerは、その新しいepochの最初のパケットをMIDI配信前に破棄する。さらにepoch barrierで公開済み入力をretireし、`AuProcessor::reset`を呼ぶ。このresetは`AudioUnitReset`であり、AU音源のMIDIボイスを必ず終了する操作ではない。ホストはnote-offを送信済みと認識し、子はそのパケットをretire済みと認識するため、その後はnote-offを送る側がなくなる。

Perihelionを使ったグラフ診断では、停止直前のVln1 Tremのキー78・83とCbのキー35を確認した。対応するnote-offは停止パケットに公開されていた。停止後12秒相当を処理しても末尾peakは0.109552で、無音のアサーションが失敗した。

修正はAUのepoch reset完了時に、子の`InputEventCollector`が実際に配信したノートとsustainの解放を予約する。次の処理ブロックでCC64 off、note-offの順に配信する。既存の固定容量キューと繰り越し処理を使い、コールバック側の変更、ヒープ確保、ロック、unsafeの追加はない。resetの失敗処理とepoch barrierの順序は維持する。

実装箇所:

- `crates/float-engine/src/runtime.rs`: `process_untapped`のstop epoch検出と解放要求。
- `crates/float-engine/src/graph.rs`: `release_timeline_voices_for`。
- `crates/float-plugin-sandbox/src/lib.rs`: `reset_au_timeline_epoch`、`run_au_processor_worker`、`InputEventCollector::owe_all_releases` / `flush_owed`。
- `crates/float-au/src/lib.rs`: `AuProcessorInner::reset`。

## 実曲の測定

macOS 27.3、Rust 1.97.0、debugビルド、48 kHz、256 frames、null backendを使用した。同じコピーを別々の所有ランタイムで開き、sample 480000から再生し、約6秒後にStopした。GUIも使う`transport_control`をheadlessから呼び、実際のマスター出力tapを保存した。外部プラグイン65件のうち51件がavailable、14件がunavailableだった。この構成は比較した各ランで同じだった。

表は、Stop後のWAVをデコードして求めた1秒区間の値である。時刻はStop応答後に開始したキャプチャの先頭を0秒とする。

| ソース | キャプチャ音声長 | 0〜1秒 RMS | 10〜11秒 RMS | 10〜11秒 peak | 末尾の完全1秒 RMS |
|---|---:|---:|---:|---:|---:|
| v0.2.0 (`3956ffda`) | 20.096秒 | 0.027577 | 0.024549 | 0.125875 | 0.029917（19〜20秒） |
| 修正前 (`02245cb4`) | 11.963秒 | 0.037026 | 0.030720 | 0.140383 | 0.030720（10〜11秒） |
| 修正後 | 18.917秒 | 0.007020 | 0 | 0 | 0（17〜18秒） |

修正後は1〜2秒RMSが0.000317、2〜3秒RMSが0.000001061まで減衰し、3秒以降は完全な無音になった。単なる出力ミュートではなく、音源のリリースと残響が終了する。したがって今回の再現原因は、古い出力ブロックの反復や無限フィードバックではなく、epoch resetが捨てたnote-offである。トラック別PCMは収録していない。meterは保持peakを含むため、停止後のトラック別減衰の根拠には用いなかった。

### 再実行

元プロジェクトをコピーし、プライベートな設定ディレクトリと同じworktreeのバイナリを使う。既存の`scripts/bench/engine_bench.py`の`Runtime`を再利用した診断runnerを、証拠ディレクトリに保存した。

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_INCREMENTAL=0
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
cargo build -p float-desktop --bin float-desktop --bin floatctl \
  -p float-plugin-sandbox --bin float-plugin-host
# このworktreeをcwdにして実行する。runnerは証拠ディレクトリ内のコピーだけを開く。
python3 "$EVIDENCE/stop_probe.py" repeat 480000
```

runnerが行う操作は次のとおり。

1. `FLOAT_CONFIG_DIR`、`FLOAT_DESKTOP_BIN`、`FLOAT_PLUGIN_HOST`を専用パスに設定する。
2. `floatctl launch --project "$COPY" --no-audio --http-port 0`。
3. `transport_control '{"action":{"action":"seek","sample":480000}}'`、`transport_control '{"action":{"action":"play"}}'`。
4. 4秒待ち、`capture_start '{"path":".../playing.wav"}'`、2秒待ち、`capture_stop`。
5. `transport_control '{"action":{"action":"stop"}}'`、`capture_start '{"path":".../stopped.wav"}'`。修正前の最初のランは12秒、最終ランとv0.2.0の長時間ランは20秒待ち、`capture_stop`。
6. `state`で`playing=false`を確認し、所有したランタイムだけをshutdownする。

`$EVIDENCE`は`$HERMES_HOME/projects/float-daw/transport-physical-20261111/stop`。WAV、state、runner、ログを保存した。v0.2.0はworktree内の`target/v020-src`へタグをarchiveし、その配下の専用targetでビルドした。

## 回帰テストと検証

`au_epoch_reset_preserves_releases_after_retiring_stop_packet`は、親子別々の共有メモリmappingと実際のAU epoch reset関数を使う。MIDIボイスを保持するresetをモデル化し、retire後の次ブロックにCC64 offとnote-offが届くことを検査する。修正前は配信リストが空で失敗し（exit 101）、修正後は成功した（exit 0）。ネイティブ音源の動作は上記のPerihelion再生で別に確認した。

以下はすべてexit 0。

```sh
cargo test -p float-plugin-sandbox --lib au_epoch_reset_preserves_releases -- --nocapture
cargo test -p float-plugin-sandbox
cargo test -p float-engine stop
cargo fmt -p float-plugin-sandbox -- --check
cargo clippy -p float-plugin-sandbox --all-targets -- -D warnings
```

sandboxのlibは252件成功・3件ignored。統合テストも成功した。engineのStop関連libは50件成功・3件ignoredで、選択された統合テストも成功した。

検証範囲外: GUIでの物理的なStopボタン操作、Core Audio実デバイス、Windows、workspace全体のテスト。インストール済みアプリ、実行中のユーザーアプリ、元プロジェクト、ユーザー設定は変更していない。
