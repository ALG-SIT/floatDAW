# UI・エンジン性能監査（0087）

初期精査と問題特定: Codex（オーケストレーター）。基準: origin/main 2d4a3c7、未コミット変更なし。2026-09-05。

## 初期精査

AGENTS.md、CLAUDE.md、CLAUDE.local.md、v3/v3.1/v3.2/v3.3のRT・状態・時間境界、既存testsを参照。App、Timeline、PianoRoll、ContextInspector、Knob/Fader、preview、meteringStore、engine graph/runtime/service/worker_pool/metering、plugin sandboxと既存受け入れ経路を精査。ローカル0086報告にあるcompile_reusing等は現在mainにはなく、報告だけでは実装済みと判定しない。ユーザーの追加指示を受け、開始直後の外部監査は停止し、その結果は初期判定に使わない。

|問題|根拠・再現|判断|
|---|---|---|
|取消後の旧プレビュー再適用|send(1)を保留しpush(2)、cancel(0)、1を解放すると[1,0,2]|修正: single flightと復元順序|
|メーターIPC重複|350msの遅延を付加、2.1秒で22呼出し・最大同時4件|修正: 完了後に次回予約|
|エフェクトカードのはみ出し|実Chromium:カード190px、client188、scroll229、最大40px|PR #6のgrid修正を統合し、縦スクロールと実描画gateを追加|
|エフェクトrangeのキーボード変更未反映|generic effect rangeのcommitはpointerupのみ|修正: キーボード確定を追加|
|sandbox idle busy loop|yield_nowで待機、実子プロセス3回計測93.6/96.8/97.0% CPU|PR #6のbackoff修正を統合し、同条件で再計測|
|簡易MIDI音源の周波数再計算|CompiledMidiNote::render_sample内で毎sample powf|コンパイル時へ移動、同音性とrelease計測を条件に採用|
|PianoRollのabsolute配置|playhead計算はabsolute配置の開始を0扱い|追跡課題:時間モデルとnote local_startの整合を別途検証|
|波形応答の遅着|Timelineのquery_peaksはdelete/unmount後もcacheを書け、rejectのcatchなし|追跡課題:media identityとリクエスト世代の設計が必要|
|未保存effect parameterの表示既定値|metadataForEffectの既定がminimum、DSP defaultと別|PR #6のmetadata default修正を統合|

実装前のfrontend build / 178 testsは成功。詳細な実施結果を以下へ追記する。

## 既存PRの統合

初期調査後にPR #6（head 92b3934、0086）が未マージで存在すると確認。カード幅、未保存パラメータ既定値、sandbox busy loop対策はそのPRに含まれる。新PRでの独立修正と誤認しない。ユーザーから#6のマージを許可されたため、旧baseブランチからmainへ付け替え、マージ前レビューを実施。

親の差分レビューで、compile_reusingがbus.commit_draft前に共有live processorへパラメータを書き込む点を発見。CommandBus::check_permissionはProposeで確認要求を検査しないため、拒否される混合構造batchへの影響をOpus5で再現・修正した。確認拒否とメディア欠如によるcompile失敗の両方で、残響出力が対照とbit-exactに一致する回帰テストを追加。親が差分レビューと65テスト成功を確認し、b279ac1をPR #6へ追加した。詳細は[0086-precommit-review.md](0086-precommit-review.md)。


## 実装と独立レビュー

- Antigravity / Gemini 3.8 Flash High: previewのsingle-flight/latest-value化、cancel後の復元順序、メーターの応答後poll、effect sliderのキーボード・拒否時復元、カード内スクロール、MIDI周波数の事前計算と回帰テスト。
- Claude Code / Claude Opus 5 (`claude-opus-5`): 親が特定したPR #6のlive effect漏れを再現し、processor再利用条件を限定。親が採用判断・統合・最終検証。
- Claude Code / Claude Sonnet 5 (`claude-sonnet-5`): UI非同期競合の独立レビュー。外部prop更新後に古いcommit成功が重複排除anchorを上書きする問題を発見し、Flashへ回帰テストと修正を委任。
- 親の追加検証: flush最終送信の応答待ちにpushが来ると取り残されるケースをred/green確認。flushをactive/pending双方が空になるまでdrainするよう補完。
- 初期調査、設計境界の判断、差分レビュー、実測、統合、PR作成は親が担当。モデル名は実際のCLI一覧・実行結果で確認。

## 性能測定

macOS / Apple Silicon、release profile。デバイス実時間再生ではなく、同じNullBackendのCPU処理時間を比較した。実機の最大トラック数やxrun改善へ一般化しない。

### 簡易MIDI音源

`cargo test --release -p float-engine --test midi_render_bench --no-run`で各worktreeを独立ビルドし、できたtest executableを`--ignored --nocapture`で実行。beforeはb279ac1（周波数事前計算なし）、afterは同じPR #6安全性修正を含む0087統合コード。両者に同一benchmarkソースを使用。重いビルド完了後、before/afterの順序を交互に入れ替え、各5run×3組=15run。

- 48,000 Hz / stereo / 128 frames、32 MIDI tracks × 4-note chord、120 BPM。
- 50blockウォームアップ後400block（1.067秒相当）を計測。ノート長は1秒なので、計測窓はrelease後の無音も含む。
- 15runの処理時間中央値: **66.154 ms → 43.916 ms（33.6%減）**。
- 平均: 65.966 ms → 43.869 ms。
- 全128 MIDI key、44.1/48/96 kHz、発音・release・seek境界を含む19位置で旧式とstereo f32 bits一致。RT allocation gateと既存golden renderも検証対象。
- ローカル証跡: `tmp/0087/bench-final.json`, `bench-final-{before,after}-{0,1,2}.log`。単発値ではなく全15値を保存。

### メーターIPC

実headless backendにつないだChromiumで`query_track_meters`の応答へ350ms遅延を付加し、2.1秒間観測。

- before: 22呼出し、同時最大4件。
- after: 5呼出し、同時最大1件。
- 停止したpoll handleからの遅延応答は破棄。応答が遅い環境では表示更新頻度も下がる設計。
- 証跡: `tmp/0087/ui-integrated/results.json`、`verify-ui-integrated.log`。

### Sandbox待機（PR #6由来）

実sandbox子プロセスのno-input待機を1.5秒×3回、子CPU時間/wall timeで測定。

- before: 93.6 / 96.8 / 97.0%（1コア相当基準）。
- after: 2.01 / 1.96 / 2.55%、heartbeat増分14–15、shutdown exit 0。
- 改善はPR #6の512 yield後200µs sleep、親生存確認の250ms間隔化による。0087の独立実装とは扱わない。
- 証跡: `tmp/0087/idle-before.json`, `idle-integrated.json`。

## 制約・追跡課題

- PR #6安全性修正では、構造編集時に変更されたeffect、state_refあり・automation駆動のeffectを再生成するため、それらのDSP tailはリセットされる。通常のparameter-only編集と変更なし非automation effectのtail保持は維持。
- 初期精査で挙げたPianoRoll absolute配置と波形遅延応答は未修正。時間モデル・cache identityを別の小さなPRで検証する。
- 実機オーディオ/MIDI機器および市販プラグインでの聴取確認は行っていない。自動音声比較とplugin欠如時degradeを実機確認とは区別する。
- schema変更・migration・新規依存・unsafe追加なし。


## 検証記録

| 検証 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 統合後成功 |
| `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace` | 統合後445 passed / 7 ignored（benchmark・実機前提等） |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 統合後1 passed |
| `npm test` / `npm run build` | 親がnpm ci後に再実行: 203 passed / production build成功 |

workspace初回再検証では、別worktreeのreleaseビルドと重なり既存worker時間gateがp99=15.604ms（上限10.667ms）で失敗した。閾値・assertは変更せず、ビルド終了後に全workspaceを再実行して成功を確認。時間測定の環境依存性を隠さず記録する。

実headless+React検証は`tmp/0087/verify_ui.py`に手順を保存。`floatctl launch --new-project --no-audio --http-port 0`、`add-track`、EQ/reverb挿入、`floatui open`/`eval`/`snapshot`/`screenshot`、keyboard変更、Undo、`apply_batch`拒否注入後の値復元、応答遅延poll、`state`とのrevision照合、shutdownを実施。既存統合検証でtrack数1、revision 3→4（keyboard）→5（Undo後の再編集）、表示/backend一致、snapshot.errors=[]。

ネイティブE2Eの初回失敗は、初回ProjectStartダイアログがAddTrackボタンを覆っていたため。保存したWKWebView screenshotで原因特定し、Flashが実WebDriverクリックでEmpty projectを選ぶ共有startup helperを追加した。既存のイベント喪失・再同期アサーションは保持。


### 最終統合検証

- `npm ci && npm run build && npm test`: 親が再実行、203 passed。
- `npm run e2e:build && npm run e2e`: macOS WKWebView、2 spec / 6 tests全成功。`tmp/0087/e2e-final{,-build}.log`。テスト終了後に自身の残留プロセスがないことを確認し、通常production frontendとe2e featureなしのdebug backendへ戻した。
- `scripts/agent_accept.sh --work "$PWD/tmp/0087/accept-final" --keep`: peak=0.5、rms=0.3535359、48kHz stereo / 48,384 frames、不連続=0、non-finite=0、dropped_samples=0。`capture.wav`を`float-audio-lab analyze`で検証した結果は`analyze.json`。
- `scripts/plugin_degrade_matrix.sh --work "$PWD/tmp/0087/degrade-final" --keep`: 15条件すべて成功。
- `scripts/ui_layout_check.sh --work "$PWD/tmp/0087/layout-final" --keep`: track-header / channel-strip / ci-panel / rack-deviceの実在と描画範囲を検証、違反0件。最下部sliderもscrollIntoView後に到達可能。
- `python3 tmp/0087/verify_ui.py`: 最終通常ビルドで再実行。1 track / EQ+reverb、keyboardでrevision3→4、Undoおよび拒否時はslider=0へ復元、再編集後frontend/backend revision=5、errors=[]。遅延pollは5calls / maxActive=1。
- スクリーンショット: `tmp/0087/layout-final/layout-mixer.png`, `layout-device.png`, `layout-device-scrolled.png`、`tmp/0087/ui-final/device.png`。CIのagent-acceptance artifactへlayout PNGを追加してレビュー可能にした。
- ログ・プロジェクト・生成物はgitignoreされた`tmp/0087`に保存し、コミットへ含めない。公開可能な結果は本報告へ転記。
