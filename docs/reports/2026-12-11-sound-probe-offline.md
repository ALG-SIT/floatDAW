# 音色の試聴音が音の途中で無音になる不具合（2026-12-11）

## 症状

保存した音色の試聴音（`crates/float-engine/src/sound_probe.rs`、版 `dry-multiregister-v1`）で、音の途中が完全な無音になるものがあった。
Mac Studio の保存済み音色 546件（`status=ready`）を調べると、57件で、押さえている間に大きな音から急にサンプル値 0 が続く区間があった。
内訳は Kontakt 8 が 47件、BBC Symphony Orchestra が 10件で、どちらもディスクからサンプルを読むサンプラーである。

`Scarbee Jay-Bass Neck`（Kontakt 8）では6音すべてで途切れていた。
無音は音の頭から 278〜561ms で始まり、6音とも音を離す 700ms でちょうど終わった。
離した後はリリースのサンプルが鳴った。

試聴音から計算する値（音高のずれ、余韻、帯域）と検索用のベクトルは、この欠けた音声から作られていた。

## 原因

試聴の子プロセスは実時間モードで起動していた（VST3 は `kRealtime`、AU は `kAudioUnitProperty_OfflineRender` なし）。
5秒の準備の後、12秒のフレーズは待ちを入れずに実時間より速く描く。
実時間モードの Kontakt は、音を鳴らすときにサンプルをディスクから読み、読み込みが間に合わないとサンプル値 0 を返す。
ページキャッシュにサンプルが載っていない状態で試聴すると、先読み分を使い切ったところで無音になる。
離した後は先読み済みのリリースのサンプルに切り替わるので、無音が離す時刻で終わる。

## 再現と確認の方法

サンプルのファイルを `mmap` と `msync(MS_INVALIDATE)` でページキャッシュから追い出し、保存済みの状態から試聴音を描き直した。
追い出しの効果は、Jay-Bass の 290MB のサンプルファイルの読み込み時間で確かめた（追い出し前 0.02秒、追い出し後 6.1秒）。
各条件を2回ずつ描いた。

描き直しには、`sound_probe.rs` の無視テスト `render_saved_state_with_real_plugin` を使う。

```sh
cargo build -p float-plugin-sandbox --bins --release
codesign -f -s - --entitlements apps/desktop/scripts/plugin-host.entitlements.plist \
  target/release/float-plugin-host
FLOAT_PLUGIN_HOST_PATH=$PWD/target/release/float-plugin-host \
FLOAT_PROBE_PLUGIN=au:aumu:NiK8:-NI- \
FLOAT_PROBE_STATE=<config>/sound-library/captured/<sound_id>/state.bin \
FLOAT_PROBE_OUT=/tmp/probe.f32 \
cargo test -p float-engine --release --lib \
  sound_probe::tests::render_saved_state_with_real_plugin -- --ignored --exact --nocapture
```

出力は 48 kHz・ステレオの little-endian f32 を交互に並べた生データである。
VST3 の `FLOAT_PROBE_PLUGIN` には `vst3:/Library/Audio/Plug-Ins/VST3/Vital.vst3` のようにバンドルのパスも渡せる。

## 結果

処理のしかたと準備の待ち方を切り替えた一時的な実装で比べた結果を表1に示す。
「待ち」は ADR-0098 の、子プロセスのディスク読み込みと CPU 使用が落ち着くまで待つ仕組みである。

表1　キャッシュを冷やした状態で途切れた音の数（6音のうち、2回）

| 音色 | 実時間（v1） | 実時間＋待ち | オフライン | オフライン＋待ち |
| --- | --- | --- | --- | --- |
| Kontakt `Scarbee Jay-Bass Neck` | 6, 6 | 6, 6 | 0, 0 | 0, 0 |
| Kontakt `Noire Pure Grand` | 1, 1 | — | — | 0, 0 |
| BBC SO `Violins Spiccato` | 0, 2 | — | — | 0, 0 |

- キャッシュが温まった状態では、実時間のままでも Jay-Bass は途切れなかった。
- 待ちを足しても直らなかった。実時間モードの Kontakt は準備中にサンプルを読まず、待ちが下限の5秒で終わった。
- 実時間で冷えた状態から描いた Jay-Bass の試聴音は、保存済みの試聴音と同じ位置で途切れた。

この PR の実装（オフラインだけ）で、同じ3音色と、比較用に Vital の3音色を、キャッシュを冷やして2回ずつ描いた結果を表2に示す。

表2　この PR の実装での確認

| 音色 | 途切れた音 | 描画時間 | 2回の差の最大 |
| --- | --- | --- | --- |
| Kontakt `Scarbee Jay-Bass Neck` | 0, 0 | 7.6秒, 6.7秒 | 0 |
| Kontakt `Noire Pure Grand` | 0, 0 | 6.9秒, 6.9秒 | 4.7×10⁻¹⁰ |
| BBC SO `Violins Spiccato` | 0, 0 | 5.7秒, 5.6秒 | 0 |
| Vital `DPG Bass Reece` | 0, 0 | 5.5秒, 5.4秒 | 0 |
| Vital `DPG Pad01` | 0, 0 | 6.5秒, 6.5秒 | 0 |
| Vital `DPG Lead FutureSaw` | 0, 0 | 5.7秒, 5.6秒 | 0 |

Vital の3音色は、保存済みの v1 の試聴音とサンプル単位で一致した。
ただし、オフライン処理のときに品質の設定（オーバーサンプリングなど）を切り替えるプラグインでは、試聴音が変わることがある。

途切れの数え方は、押さえている間（音の頭から 20ms 以降、離す 5ms 前まで）に、直前 5ms の RMS が −50 dBFS を超える状態から 256 サンプル以上サンプル値 0 が続く区間である。
離した直後に止まる音色（リリースが 0 の Vital `DPG Bass Hardcore` など）は数えない。

## 既知の制約

- ホストは1ブロックの返答を500ms（`SANDBOX_HEARTBEAT_DEADLINE`）まで待つ。遅いディスク（外付けの HDD、ネットワーク上の場所など）で1ブロックの読み込みがこれを超えると、途切れた試聴音ではなく試聴の失敗になる。書き出しと同じ上限である。
- AU が `OfflineRender` を受け付けない場合、子プロセスは実時間モードのまま描く。このとき `conditions.processing_mode` は `realtime-stepped-fallback` になり、途切れが残り得る。

- Kontakt の子プロセスは、オフライン処理でも試聴後に正常に終われない（`conditions.shutdown.graceful=false`）。試聴音は全サンプルを受け取ってから終了処理に入るので、試聴音には影響しない。途切れとは別の問題である。
- 版を上げたので、保存済みの音色は次に登録されるときに新しい版で描き直される。以前の版の登録は残り、同じ状態の音色が検索結果に2件出ることがある。途切れた音声から作った以前の版の分析値とベクトルも、そのまま検索の順位を持つ。同じプラグインと状態のハッシュで現行の版が登録済みなら以前の版を検索から外すことを、次の課題とする。
- 確かめた音色は上の6つで、ほかのディスクから読むサンプラー（UVI、Spitfire の他製品など）は確かめていない。
