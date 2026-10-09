# プロジェクトハブとプラグインホスティング: 途中経過の検証

これは途中経過の記録であり、タスクの受け入れ判定ではない。ネイティブの外部エディタのライフサイクル、マルチバスのルーティング、CI の全 gate、release と実機の性能は進行中である。ソースの変更は `codex/host-contracts` にあり、分離した worker のブランチを使っている。

## UI とコマンドの動作

macOS のアプリのバンドルを、使い捨ての `FLOAT_CONFIG_DIR` と `--no-audio` で起動した。Computer Use で、プロジェクト前のホーム、プロジェクト作成前の設定、サンプルの選択、ネイティブの保存先ピッカーのキャンセルと再試行を確認した。

Pulse を作成すると MIDI トラックが 2 本開いた。切り離した Float Synth のエディタで Attack を 10 ms から 25 ms に変更した。エディタを閉じると、その値はメインのウインドウに保持された。Undo で 10 ms に戻った。この実行は、後の表示名とプリセットの調整より前に行われたため、その調整のネイティブでの再生は未実施である。

プリセットのエンドポイントは、パラメータの map 全体を検証してから、revision で守られた 1 回の CommandBus トランザクションで適用する。部分的に不正なプリセットを拒否して状態を変えないこと、2 つのパラメータを 1 つの revision で受け入れること、両方を一緒に Undo できることをテストで確認した。切り離したエディタの capability は、自分のインスタンスの読み取り、パラメータの書き込み、close、アプリ設定の読み取りに限る。capability と automation の契約のテストは成功した。

統合後のフロントエンドの検証: `npm test` は 41 files / 292 tests 成功。`npm run build` は成功した。ただし Vite は、既存の ineffective dynamic import と、500 kB を超える entry chunk（gzip の前で 616.80 kB）を警告した。警告のない状態ではない。

## 実プラグインの処理（debug、48 kHz、NullBackend）

`scripts/verify_plugin_host.py` は、分離した実際のヘッドレス host を起動し、CommandBus を通してノートを入力する。plugin の health が利用可能であることを要求し、有限で聞こえる音を描画し、不透明な plugin state の blob を保存する。その後、process と session lock の終了を待ち、保存したプロジェクトを reload する。これらは実際の plugin のバイナリで行う検査である。ハードウェアのスピーカーやループバックでの採取、CPU のベンチマークではない。

| Plugin | Backend / role | Peak | RMS | 保存と reload | 証跡ディレクトリ |
| --- | --- | ---: | ---: | --- | --- |
| Apple LowPass | AU / effect | 0.0605674 | 0.0369832 | 成功 | `tmp/0089/live-au-lowpass-retry` |
| Steinberg SDK AGain | VST3 / effect | 0.0604724 | 0.0183687 | 成功 | `tmp/0089/live-vst3-again-retry` |
| Steinberg SDK Note Expression Synth | VST3 / instrument | 0.0746773 | 0.0231920 | 成功 | `tmp/0089/live-vst3-note-expression` |

AGain は、明示的な `vst3:0=0.5` のパラメータの commit、保存、reload にも成功した（`tmp/0089/live-vst3-again-parameter`）。レポートには、試したデスクトップのバイナリの SHA-256、パラメータのメタデータ、plugin の health、state の hash、前後の WAV ファイルが含まれる。reload の後に音が出ていることを検査する。任意のサードパーティの楽器は、インスタンス化をまたいでビット一致するとは主張しない。証跡はローカルに置き、Git の対象外である。

デスクトップ、scanner、plugin-host のバイナリをビルドした後の再現手順:

```bash
python3 scripts/verify_plugin_host.py --bin-dir target/debug \
  --output tmp/0089/au-lowpass-new-run \
  --plugin-id 'au:aufx:lpas:appl' --role effect
python3 scripts/verify_plugin_host.py --bin-dir target/debug \
  --output tmp/0089/vst3-again-new-run \
  --plugin-id "vst3:$PWD/target/vst3sdk-xcode/VST3/Release/again.vst3" \
  --role effect --parameter 'vst3:0=0.5'
```

最初の harness の実行は、shutdown の確認と process の終了が競合し、reload の session lock で失敗した。harness は process の終了を待つように修正し、再試行で成功した。backend の prefix がないケースは CommandBus が期待どおり拒否した。正しい VST3 の呼び出しは上に示したとおりである。どちらの失敗した試行も、成功した live 検証としては数えない。

## その後の実プラグインと gate の結果

同じ分離した host の harness で、AU Vital（instrument）、AU Raum（effect）、VST3 Raum（effect）も成功した。保存と reload の後に、利用可能な health を保った。

| 証跡ディレクトリ | 保存前の Peak | 保存前の RMS |
| --- | ---: | ---: |
| `tmp/0089/live-au-vital` | 0.3583130 | 0.1260157 |
| `tmp/0089/live-au-raum` | 0.1862811 | 0.0527560 |
| `tmp/0089/live-vst3-raum` | 0.1862811 | 0.0527560 |

VST3 の Vital は、この時点では**不合格**だった（`tmp/0089/live-vst3-vital-bounded`）。opaque state は保存できたが、reload で `plugin_state_load_failed` になった。plugin の health は利用可能のままでなければならないため、フォールバックの音が出ていても harness は通さない。この不合格は、後述の `89724d3` で修正済みである。

`cargo test --workspace` では、sandbox のテスト 2 件が失敗した（`tmp/0089/workspace-tests-interim.log`）。dynamic latency と latency clamp のテストである。実際の SDK の HostChecker は、controller のパラメータ更新、component の activation、controller の終了が、誤ったスレッドで行われたと報告した。SDK のスレッドの所有権を修正中であり、これらのテストは無効化せず、成功としても数えていない。このテストは、後述の `vst3_` の再実行で 6/6 成功している。

既存の `shared_cell_miri_smoke` の gate は、nightly の Miri で成功した。これは、まだ残っているマルチバスの音声経路と workspace 全体の gate の代わりにはならない。

## ネイティブ WebView の回帰の checkpoint

統合された `a156c49` の checkpoint で、`npm run e2e:build` と `npm run e2e` が成功した。`uirun01.spec.ts`（2 tests）と `resync.spec.ts`（4 tests）である。実行には `FLOAT_CONFIG_DIR=tmp/0089/e2e-config`、使い捨ての `/tmp/float-e2e-0089.floatproj`、root worktree 自身の debug バイナリを使った。ログは `tmp/0089/e2e-native.log` にある。完了後に、対応するテストのプロセスは残っていない。
既存のこれらのケースは、権威ある state と DOM の一致、前面化とイベントの欠落からの回復を対象とする。ネイティブのサードパーティ製エディタの操作は対象外である。
build では、上記の Vite の警告に加えて、libc++ の deployment-target の警告も出た。`e2e` のバイナリはテスト専用であり、製品と後続の実プラグインの検査の前に、通常の build に置き換える必要がある。

## React と backend のルーティング UI の checkpoint

ルートの `floatui` の Chromium セッションは、`tmp/0089/floatui-routing.floatproj` の実際のヘッドレス runtime に接続した。オーディオの設定では、UR22C のオーディオと MIDI のポートが並んだ。自動化専用の file と注入のソースは、設定のドロップダウンに出なかった。スクリーンショットは `tmp/0089/settings-audio-live.png`。

CommandBus のフィクスチャで、Keys（audio と Apple LowPass）と Room（bus）を作り、通常の send を作成した。`get_plugin_bus_layouts` は、ライブの stereo の入力と出力、128 サンプルの遅延を返した。実際の UI で PRE / POST をクリックすると、backend の send が PRE に変わった。`mixer-snapshot.json` と `mixer-backend-state.json` は、どちらも revision 3 を報告し、UI のエラーはなかった。これは通常の send の UI の配線を証明するものである。plugin のポートのルーティングは、グラフへの統合と、別途の音の試験がまだ残っている。

スクリーンショットで、バスのセレクタが小さすぎることが分かった。ラベルは 11 px、セレクタは 12 px で高さ 28 px とし、より広いストリップの中で積み重ねた。キーボードの focus には見える輪郭を付けた。確認済みのスクリーンショットは `tmp/0089/mixer-send-controls-readable.png`。この調整の後、フロントエンドの build と 42 files / 303 tests の全件が成功した。前述の Vite の警告は残っている。

## state の stream と VST3 の回帰の追跡

以前の Vital の VST3 の失敗は、`89724d3` で解決した。component は、最後の短い IBStream の読み取りが成功したにもかかわらず、host が失敗を返したため、切り捨てられた state を受け取っていた。実装は SDK の MemoryStream の契約に従うように変えた。EOF を含め、成功を返し、実際のバイト数を報告する。optional の controller の `setComponentState` は、SDK の基底実装の `kNotImplemented` を返してよい。component の状態の復元の本物の失敗は、引き続きエラーとする。

- `PATH=/opt/homebrew/bin:$PATH cargo test -p float-vst3 -- --nocapture`: 10 passed。bridge の short-read と EOF の回帰、実際の SDK のバンドルを含む。
- 対象の fmt と `-D warnings` の Clippy: 成功。
- `python3 scripts/verify_plugin_host.py --bin-dir target/debug --output tmp/0089/live-vst3-vital-stream-fixed --plugin-id vst3:/Library/Audio/Plug-Ins/VST3/Vital.vst3 --role instrument`: 成功。分離したプロジェクトを保存し、runtime を shutdown してから開き直した。health は利用可能のままだった。オフラインの前後の peak は 0.358339459、RMS は 0.126015731。RT の前後の peak は 0.491481125 / 0.358336449、RMS は 0.068073899 / 0.067306697。どちらも dropped sample、non-finite sample、xrun の差分は 0 と報告された。RT の値は異なるものを報告するのであり、ビット一致は主張しない。バイナリの hash と全測定値はレポートにある。
- main thread での controller の drain、latency の publication、一時的な bypass のライフサイクルの修正を統合した後、`FLOAT_REQUIRE_VST3_SDK=1 cargo test -p float-plugin-sandbox --features vst3-child --test sandbox vst3_ -- --nocapture` が、6 件すべて成功した。以前に失敗していた dynamic latency と clamp のテストを含む。ログは `tmp/0089/vst3-thread-complete.log`。

これらの結果は、ピンポイントの回帰テストであり、最終の性能の gate や、実機の受け入れの gate ではない。マルチバスのグラフの統合は、なお検討中である。
