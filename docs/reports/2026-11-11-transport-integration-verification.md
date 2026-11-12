# Transport・export修正の結合検証

## 結論

`35d84259a439b3c1425d348c7d32de719051535f` の結合による破損は確認されなかった。通常のStop、表示メタデータの編集、構造編集後の保存・再起動は実プロジェクトのコピーで動作した。製品コードの変更は加えていない。

受入条件のうち、連続操作後の「5秒以内に完全な無音」と、実プロジェクトの連続export成功は成立しなかった。前者はmainでも5秒を超える減衰を観測した。後者は利用できない14個のVST3によってmainでも拒否された。これらを結合の退行と分類して安全検査を緩める根拠は得られなかった。

## 環境と保護範囲

- macOS 27.3、Rust/Cargo 1.97.0、Bun 1.4.4、debugビルド。
- worktree: `tp-integ`、branch: `fix/transport-integ-20261111`。
- `CARGO_TARGET_DIR=$PWD/target`、`CARGO_INCREMENTAL=0`。通常ゲートはSDKなしの既定構成。
- 実プロジェクトはPerihelionのディレクトリコピー。null backend、48 kHz、256 frames、プライベートな`FLOAT_CONFIG_DIR`を使った。
- コピーは依頼された`transport-physical-20261111/integ/`以下の`perihelion.floatproj`、`engine-copy.floatproj`、`main-copy.floatproj`、`sdk-copy.floatproj`。
- 元プロジェクト内の全通常ファイルのSHA-256を実行前後で比較し、一致した。所有したランタイムと子プロセスだけを終了し、終了待ちまで検査した。
- canonical checkout、他worktree、インストール済みアプリ、ユーザーが起動したアプリ、ユーザー設定は変更していない。

## 品質ゲート

コマンドはworktreeをcwdにして`zsh -lic`で実行した。表の成功数は各Cargo targetの最終サマリーから集計し、子テストのサマリーを重複計上していない。

| コマンド | 結果 |
|---|---|
| `cargo fmt --all -- --check` | exit 0。終了時にも再実行してexit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0、44.35秒 |
| `cargo test -p float-engine --lib` | 初回exit 101。593成功、1失敗、46 ignored。後述のcapture fixtureで失敗 |
| `cargo test -p float-engine --tests` | exit 0。lib 594成功・46 ignored、統合テスト239成功・31 ignored |
| `cargo test -p float-engine --tests --no-fail-fast` | 別の再実行でもexit 0。同じ594+239成功 |
| `cargo test -p float-plugin-sandbox` | exit 0。309成功、11 ignored（libは252成功・3 ignored） |
| `cargo test -p float-plugin` | exit 0。45成功 |
| `cargo test -p float-core` | exit 0。166成功 |
| `cargo test -p float-tools` | exit 101。169成功、1失敗、3 ignored。lib 76成功。ONNX用Python依存不足でtool_apiが失敗 |
| `cargo test -p float-desktop` | exit 0。887成功、9 ignored。libは691成功・3 ignored |
| `cargo test -p float-desktop --no-fail-fast` | 別の再実行でもexit 0。同じ887成功・9 ignored |
| `bun install --frozen-lockfile` | exit 0 |
| `bun run test`（apps/desktop） | exit 0。Vitest 122ファイル・1370成功、Node 28成功 |
| `node_modules/.bin/tsc -b`（apps/desktop） | exit 0 |
| `bun run build`（apps/desktop） | exit 0 |

同一worktreeのhelperを別々にビルドした。

```sh
cargo build -p float-plugin-sandbox --bin float-plugin-host
cargo build -p float-self-clap
export FLOAT_PLUGIN_HOST="$PWD/target/debug/float-plugin-host"
export FLOAT_SELF_CLAP_PATH="$PWD/target/debug/libfloat_self_clap.dylib"
cargo build -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins
```

### 失敗の分類

1. **capture fixtureの一過性失敗：退行か既存flakeかの確定には至らない。** `capture::tests::capture_writes_exact_stream_and_reports_overflow`が`report.frames`の期待6に対して4で失敗した。fixtureは20 msのsleepによってwriterのドレイン完了を仮定する。`capture.rs`はmainから変更されていない。結合版の通常並列スイートを2回再実行すると成功した。main `02245cb4`をこのworktree内へarchiveし、同じツールチェーンで当該テストをコンパイル・実行すると成功した。mainのコンパイル済みlib全体も3回実行し、各584成功・46 ignoredだった。mainで同じ失敗を再現したとは扱わない。
2. **既存のfixture依存不足。** `test_refine_draft_with_model_success_and_degrade_and_routing_violation`は`ModuleNotFoundError: No module named 'onnxruntime'`に続く`status.success()`で失敗した。mainの同名テストもexit 101で同じ失敗を再現した。worktree内の`training_venv`へ`training/requirements.txt`を導入し、`PATH`の先頭へ置いたうえで`cargo test -p float-tools --test tool_api`を実行すると46成功・exit 0。ONNXの実生成・推論成功出力も得た。`cargo test -p float-tools --doc`もexit 0。元の失敗ログは保持した。

## 実プロジェクト

以前の`stop_probe.py`が使う`scripts/bench/engine_bench.py`の`Runtime`を再利用し、同じ`transport_control`、`capture_start`、`capture_stop`を呼んだ。証拠とrunnerはignoredの`tmp/integ/`以下にある。全シナリオのRPC応答、state、WAV、結果JSONを保存した。

### (a) 約6秒再生してStop

sample 480000へseekし、4秒再生、2秒キャプチャしてStopした。再生中RMSは0.0430131、peakは0.191632。停止後のキャプチャは618496 frames、12.8853秒、dropped samples 0だった。

| Stop応答後に開始したキャプチャの区間 | RMS | peak |
|---|---:|---:|
| 0–1秒 | 0.00573736 | 0.0810102 |
| 1–2秒 | 0.000326154 | 0.00160951 |
| 2–3秒 | 0.00000110489 | 0.0000125200 |
| 10–11秒 | 0 | 0 |

最後の非ゼロサンプルは2.6471875秒にあり、それ以降は左右とも完全に0だった。**(a)成功。**

### (b) 再生中のグループ折り畳み

同じグループのcollapsedをtrue/falseへ6回切り替えた。各操作前後の位置は次のとおりで、すべて前進した。

```text
783360 -> 828672
847360 -> 888320
906240 -> 950272
967168 -> 1005824
1024512 -> 1063936
1082880 -> 1120512
```

StopとSaveは成功した。再開後も1139968→1191936へ前進した。公開世代を直接検査する既存の実プロジェクトテストも別コピーで実行した。

```sh
FLOAT_EDIT_PROJECT="$ENGINE_COPY" cargo test -p float-engine \
  --test edit_during_playback real_project_edit_keeps_transport_usable -- --ignored --nocapture
```

exit 0。このテストは折り畳み・展開それぞれで公開世代の不変をassertする。RPCでの6回操作の各公開世代は直接取得していない。**(b)成功。**

### (c) 再生中の構造編集

RPCから空のAudio trackを追加すると採用された。位置は1213440→1274880へ前進した。Stop、Save、所有ランタイムの終了、保存したコピーの再起動に成功した。再起動後に追加したtrack IDの存在を確認し、Play後も768→53760へ前進した。

手動callback駆動の既存実プロジェクトテストでは、構造編集は安全に拒否された。公開世代0、採用世代Some(0)、deferred callbacks 0、`recreate_required=false`、位置12800→17920だった。通常の`edit_during_playback`テストも成功した。**(c)成功。**

### (d) 高速20回と再生中seek

20回の各Play後に80 ms待ち、再生中にsample `480000 + i*4800`へseekしてStopした。最後のStop後6.96秒をキャプチャした。dropped samples 0。持続発音ではなく減衰したが、要求された5秒以内の完全無音には達しなかった。

| ソース | 5–6秒 RMS | 5–6秒 peak | 最後の非ゼロサンプル |
|---|---:|---:|---:|
| 結合版 | 0.00000308130 | 0.0000251666 | 6.2733125秒 |
| main `02245cb4` | 0.00000101953 | 0.0000137168 | 5.8656042秒 |

結合版の末尾1秒RMSは3.61941e-18で、その1秒の途中まで極小の非ゼロ値が残った。mainは6秒以降、完全に0だった。結合版で再開すると2048→53504へ位置が前進した。mainも再開できた。**「5秒以内に完全無音」は両版とも未達。結合だけの退行とは分類しない。**

### (e) 16小節の連続export

先頭16小節（4/4、64拍）のloop範囲0..2676364 samplesと、5秒のtailを指定した。テンポは前半32拍が66 BPM、後半32拍が72 BPMである。期待する出力長は2916364 frames、60.7575833秒である。

購読ACKを受け取ってから`export_audio`を呼ぶrunnerで、2回とも実行した。2回目は6秒ではなく2秒の再生をStopした直後に開始した。1回目は0.502794秒、2回目は0.483603秒で`ExportPluginStateCaptureFailed`となり、いずれも同じ14個の利用不可VST3を列挙した。出力WAVは作られなかった。各拒否後のPlayは768→54016、583168→636416へ前進した。

mainでも同じ元データのコピーと同一条件でexportを呼んだ。mainはジョブを受理した後、終端イベントで`export_plugins_unavailable`を返し、同じ14個を列挙した。使用可能な51個のAUと利用不可の14個のVST3という内訳も一致した。mainでもファイルは作られず、拒否後に再生できた。

追加で公式VST3 SDKをignoredの`tmp/integ/vst3sdk`へ取得し、`STEINBERG_VST3_SDK_DIR`を指定して同一worktreeのdesktop、floatctl、helper、scannerをリビルドした。scannerの`vst3_sdk_bridge:true`を読み戻した。新しいコピーとプライベート設定でも14個は`plugin_unavailable`のままだった。こちらでも2回試し、2回目は6秒再生してStopした直後に開始したが、両方ともstate captureで拒否された。

**(e)は利用不可プラグインによって阻止された。実プロジェクトの成功したrender時間、同長の2ファイル、非無音、tailの検証結果は得られていない。** 利用不可の14個はMaster、Sub、Pad、Shimmer、Pulse、Riser、Impact、BRASS、PERC、KEYS、SYNTH、FX HALL、FX SPACE、FX DELAYにある。識別子や保存済み状態の書き換え、安全検査の緩和による代用は行っていない。

## 結合箇所の確認

- exportはStop後のcapture完了を経てsnapshotを作る。pending Saveとの共用とcapture失敗時のガード解放は、既存の`export_boundary_tests`を含む594件のlib成功で検査した。
- メタデータだけの編集はグラフ準備より前に確定し、captureやactivation admissionを通らない。実プロジェクトテストで世代不変と位置前進を確認した。
- 構造編集はcommit前のactivation admissionを通り、採用と安全な拒否の両方でtransportが継続した。
- exportのcaptureエラーと、従来のexport側のプラグイン利用不可エラーは、発生段階が違う。同じ利用不可プラグインが原因であり、成功していたexportが結合によって失敗したという比較結果は得られていない。

## 証拠と残る確認

`tmp/integ/gates.json`、各ゲートの`.log`、`real/results.json`、`main-real/results.json`、`sdk-real/results.json`に実行結果を保持する。通常runnerの終了コード0と各ゲートのexitは分けて記録した。real runnerもJSON内のassert失敗を保持しており、runnerのプロセス終了だけで成功判定していない。

GUIの物理操作、Core Audio実デバイス、Windows、Miri、利用不可VST3を復旧した状態の実プロジェクトexportは今回の確認範囲外である。追加されたファイルはこの開発レポートのみで、製品コードは検証開始時と同一である。
