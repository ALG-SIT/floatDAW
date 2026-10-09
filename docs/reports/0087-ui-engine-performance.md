# UI・エンジン性能監査（0087）

基準: origin/main `2d4a3c7`（未コミットの変更なし）。

## 初期精査

対象は、App、Timeline、PianoRoll、ContextInspector、Knob/Fader、preview、meteringStore、engine の graph / runtime / service / worker_pool / metering、plugin sandbox、既存の受け入れ経路である。初期状態では frontend のビルドと 178 テストが成功していた。

| 問題 | 根拠・再現 | 判断 |
|---|---|---|
| 取消後に古いプレビューが再適用される | send(1) を保留して push(2) し、cancel(0) を行い、1 を解放すると [1,0,2] になる | 修正: single flight と復元順序 |
| メーター IPC が重複する | 350 ms の遅延を付加すると、2.1 秒間に 22 回の呼び出しが起き、最大同時 4 件になる | 修正: 完了後に次回を予約する |
| エフェクトカードがはみ出す | 実 Chromium で、カードは 190px、client は 188、scroll は 229、最大 40px のはみ出し | PR #6 の grid 修正を統合し、縦スクロールと実描画の gate を追加 |
| エフェクトの range をキーボードで変えても反映されない | generic effect range の commit は pointerup だけで行われる | 修正: キーボードでの確定を追加 |
| sandbox の待機がビジーループになる | `yield_now` で待機する。実子プロセスの 3 回の計測で 93.6 / 96.8 / 97.0% CPU | PR #6 の backoff 修正を統合し、同じ条件で再計測 |
| 簡易 MIDI 音源で周波数を毎サンプル再計算する | `CompiledMidiNote::render_sample` 内で毎サンプル `powf` を呼ぶ | コンパイル時へ移動。同音性と release の計測を条件に採用 |
| PianoRoll の absolute 配置 | playhead の計算は、absolute 配置の開始を 0 として扱う | 追跡課題: 時間モデルと note の local_start の整合を別途検証する |
| 波形応答の遅着 | Timeline の query_peaks は、削除またはアンマウント後も cache に書き込める。reject を catch していない | 追跡課題: media identity とリクエストの世代の設計が必要 |
| 未保存の effect パラメータの表示既定値 | metadataForEffect の既定値が minimum で、DSP の既定値と異なる | PR #6 の metadata 既定値の修正を統合 |

## 既存 PR との統合

カード幅、未保存パラメータの既定値、sandbox の busy loop 対策は、未マージの PR #6（コミット `92b3934`、[0086-precommit-review.md](0086-precommit-review.md)）に含まれる。本報告の独立した修正ではない。

PR #6 の差分レビューで、`compile_reusing` が `bus.commit_draft` の前に共有のライブプロセッサへパラメータを書き込む点が見つかった。`CommandBus::check_permission` は Propose の段階で確認要求を検査しないため、拒否される混合構造の batch に影響が及ぶ。確認拒否とメディア欠如による compile 失敗の両方で、残響出力が対照とビット単位で一致する回帰テストを追加し、PR #6 に統合した。詳細は [0086-precommit-review.md](0086-precommit-review.md) を参照する。

## 実装とレビュー

- preview の single-flight と最新値化、cancel 後の復元順序、メーターの応答後 poll、effect slider のキーボード操作と拒否時の復元、カード内スクロール、MIDI 周波数の事前計算と、それぞれの回帰テストを実装した。
- PR #6 のライブ effect の漏れを再現し、プロセッサの再利用条件を限定した。
- UI の非同期の競合を独立にレビューし、外部の prop 更新後に古い commit の成功が重複排除の anchor を上書きする問題を見つけた。回帰テストを追加して修正した。
- flush の最終送信の応答待ち中に push が来ると、その push が取り残される問題を見つけた。flush は active と pending の両方が空になるまで drain するように補完し、red と green の両方で確認した。

## 性能測定

macOS / Apple Silicon、release profile で測定した。デバイスの実時間再生ではなく、同じ NullBackend の CPU 処理時間を比較した。実機の最大トラック数や xrun の改善へは一般化しない。

### 簡易 MIDI 音源

`cargo test --release -p float-engine --test midi_render_bench --no-run` で各 worktree を独立にビルドし、できた test executable を `--ignored --nocapture` で実行した。before は b279ac1（周波数の事前計算なし）、after は PR #6 の安全性修正を含む 0087 の統合コードである。両者に同一の benchmark ソースを使った。重いビルドが終わった後、before と after の順序を交互に入れ替え、各 5 run × 3 組、計 15 run を測定した。

- 48,000 Hz / stereo / 128 frames、32 MIDI トラック × 4 音の和音、120 BPM。
- 50 block のウォームアップの後、400 block（1.067 秒相当）を計測した。ノートの長さは 1 秒なので、計測の窓には release 後の無音も含まれる。
- 15 run の処理時間の中央値は **66.154 ms → 43.916 ms（33.6% 減）**。
- 平均は 65.966 ms → 43.869 ms。
- 全 128 MIDI キー、44.1 / 48 / 96 kHz、発音、release、seek の境界を含む 19 の位置で、旧式と stereo f32 のビットが一致した。RT の allocation gate と既存の golden render も検証した。
- 証跡は gitignore された `tmp/0087` に保存した。単発の値ではなく、15 値すべてを保存している。

### メーター IPC

実 headless backend に接続した Chromium で、`query_track_meters` の応答に 350 ms の遅延を付加し、2.1 秒間観測した。

- before: 22 回の呼び出し、同時最大 4 件。
- after: 5 回の呼び出し、同時最大 1 件。
- 停止した poll handle からの遅延応答は破棄する。応答が遅い環境では、表示の更新頻度も下がる設計である。

### Sandbox の待機（PR #6 由来）

実 sandbox の子プロセスについて、no-input 待機を 1.5 秒 × 3 回行い、子の CPU 時間と wall time で測定した。

- before: 93.6 / 96.8 / 97.0%（1 コア相当の基準）。
- after: 2.01 / 1.96 / 2.55%。heartbeat の増分は 14〜15、shutdown の exit は 0。
- 改善の要因は PR #6 の、512 回の yield の後に 200 µs の sleep を入れる変更と、親の生存確認を 250 ms 間隔にした変更である。0087 の独立した実装としては扱わない。

## 制約と追跡課題

- PR #6 の安全性修正では、構造編集で変更された effect と、state_ref を持つ effect または automation で駆動される effect を再生成する。そのため、それらの DSP tail はリセットされる。通常の parameter-only の編集と、変更がなく automation もない effect の tail は保持される。
- 初期精査で挙げた PianoRoll の absolute 配置と、波形の遅延応答は未修正である。時間モデルと cache identity を、別の小さな PR で検証する。
- 実機のオーディオ / MIDI 機器と市販プラグインでの聴取確認は行っていない。自動の音声比較と、プラグインが無いときの degrade は、実機の確認とは区別する。
- schema の変更、migration、新規依存、unsafe の追加はない。

## 検証記録

| 検証 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 統合後に成功 |
| `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace` | 統合後 445 passed / 7 ignored（benchmark や実機が前提のテスト） |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 統合後 1 passed |
| `npm test` / `npm run build` | npm ci の後に再実行: 203 passed / production build 成功 |

workspace の再検証の初回は失敗した。別 worktree の release ビルドと時間が重なり、既存の worker 時間 gate が p99 = 15.604 ms（上限 10.667 ms）で失敗した。閾値と assertion は変えず、ビルドの終了後に workspace 全体を再実行して成功を確認した。時間測定は環境に依存するため、その点を記録しておく。

実 headless と React の検証手順は `tmp/0087/verify_ui.py` に保存した。手順は次のとおり。`floatctl launch --new-project --no-audio --http-port 0`、`add-track`、EQ と reverb の挿入、`floatui open` / `eval` / `snapshot` / `screenshot`、キーボードでの変更、Undo、`apply_batch` の拒否を注入した後の値の復元、応答遅延の poll、`state` との revision の照合、shutdown。既存の統合検証では、トラック数 1、revision は 3 → 4（キーボード）→ 5（Undo 後の再編集）と推移し、表示と backend が一致し、`snapshot.errors=[]` だった。

ネイティブ E2E の初回は失敗した。最初のプロジェクト開始ダイアログが AddTrack ボタンを覆っていたためである。保存した WKWebView の screenshot で原因を特定し、実 WebDriver でクリックして Empty project を選ぶ共有の startup helper を追加した。既存のイベント喪失と再同期の assertion は残した。

### 最終統合検証

- `npm ci && npm run build && npm test`: 再実行して 203 passed。
- `npm run e2e:build && npm run e2e`: macOS WKWebView で 2 spec / 6 tests がすべて成功。テストの終了後に、残留プロセスがないことを確認した。通常の production frontend と、e2e feature なしの debug backend に戻した。
- `scripts/agent_accept.sh --work "$PWD/tmp/0087/accept-final" --keep`: peak = 0.5、rms = 0.3535359、48 kHz stereo / 48,384 frames、不連続 0、non-finite 0、dropped_samples 0。`capture.wav` を `float-audio-lab analyze` で検証した。
- `scripts/plugin_degrade_matrix.sh --work "$PWD/tmp/0087/degrade-final" --keep`: 15 条件がすべて成功。
- `scripts/ui_layout_check.sh --work "$PWD/tmp/0087/layout-final" --keep`: track-header、channel-strip、ci-panel、rack-device の存在と描画範囲を検証し、違反 0 件。最下部の slider は scrollIntoView の後に到達できる。
- `python3 tmp/0087/verify_ui.py`: 最終の通常ビルドで再実行した。トラック 1、EQ と reverb、キーボードで revision 3 → 4、Undo と拒否時は slider = 0 へ復元、再編集後の frontend と backend の revision は 5、errors = []。遅延 poll は 5 calls、maxActive = 1。
- スクリーンショットは `tmp/0087` の layout 用と ui-final 用に保存した。CI の agent-acceptance artifact に layout の PNG を追加し、レビューできるようにした。
- ログ、プロジェクト、生成物は gitignore された `tmp/0087` に保存し、コミットには含めない。公開できる結果は本報告に転記した。
