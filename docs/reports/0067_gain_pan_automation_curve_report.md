# 0067 トラック gain/pan オートメーション + カーブ形状 実装報告

## 実施結果

設計書 `docs/design/0067_gain_pan_automation_curve.md` を正典として、0067の core / engine / persist / schema / MCP の範囲を実装した。受け入れ条件は次の3点で、いずれも数値、レンダリング、移行のテストで確認した。

- トラックの Volume / Pan のオートメーションが再生に反映される。
- カーブ形状が `value_at` に反映される。
- 旧プロジェクトを後方互換でロードできる。

## 実施内容

### データモデルと後方互換

- `AutomationTarget` を、`Plugin { .. }` / `TrackFader { track }` / `TrackPan { track }` のタグ付き enum に変えた。
- カスタムの `Deserialize` により、旧来のタグなしのフラットな target は `Plugin` として読み込む。
- `AutomationTarget::default()` は、nil instance の `Plugin` を返す。既存のプレースホルダの意味を保つ。
- `CurveShape`（`Linear` / `Hold` / `Bezier { tension }`）を加えた。`AutomationPoint.curve` は `#[serde(default)]` で追加した。curve がない場合は `Linear` になる。
- ネイティブのトラックのレーンは、プラグインを差し替えても孤立しない。再接続の処理でも有効のまま保つ。

### Command の層

- `AddAutomationPoint.curve: Option<CurveShape>` を加えた。省略した場合は `Linear` とする。
- `SetAutomationCurve` を `{ target, point_index, curve }` として実装した。
- `track:<uuid>:fader` と `track:<uuid>:pan` を解決し、対象のトラックの上に有効なレーンを作る。新しいネイティブのレーンの timebase は、設計どおり Musical を既定とする。
- Pan の値域、値の有限性、Bezier の tension の有限性、対象のトラック、point index は、Command の既存の検証経路で検査する。
- `SetAutomationCurve` の取り消しは、既存のスナップショットによる取り消しで旧 curve を正確に戻す。専用のテストで確認した。

### エンジンと RT の経路

- compiled point に `CurveShape` を保持する。`value_at` は、区間ごとに Linear / Hold / Bezier を評価する。
- Bezier の tension は `[-1, 1]` にクランプする。線形と3次の ease-in / ease-out の、単調な線形ブレンドで評価する。tension が有限でない場合も線形へフォールバックし、NaN を作らない。
- トラックごとに compiled Fader と Pan のオートメーションを加えた。Audio / MIDI、外部プラグインの後、Bus、Master、ワーカー並列処理のすべてのミックスの適用点で、タイムラインのサンプルを渡す。
- Fader は既存の `db_to_gain`、Pan は既存の左右の減衰則を再利用する。
- compiled トラックのオートメーションは、既存のオートメーションと同じアトミックな `write_state` と `manual_value` を使う。`RtEvent::SetParam` の任意の書き込みから、Touch / Latch / Suspend / Resume を配線した。
- レンダリング中に確保は行わない。追加したトラックのオートメーションのレンダリングのテストと、既存のメモリ確保なしのテスト群が通る。

### 永続化と MCP schema

- `float-persist::SCHEMA_VERSION` を 4 から 5 に更新した。schema 1〜4 のロードは引き続き許可する。
- schema 4 のタグなしの target と、curve のない point を、`Plugin` と `Linear` へ移行する回帰テストを加えた。
- `float-tools::COMMAND_SCHEMA_VERSION` を 8 から 9 に更新した。
- `AddAutomationPoint` と `SetAutomationCurve` の curve の項目と、トラックの target の規約が、公開された JSON Schema に現れることを回帰テストで確認した。

## 主な設計判断

- curve の意味は、左の点から右の点までの区間の形状とする。Hold は右の点の直前まで左の値を保つ。右の点の上では右の値になる。
- Bezier は、RT の安全性と単調性を優先する。正の tension を ease-in、負の tension を ease-out とする3次の写像に限定した。`tension = 0` は厳密に線形になる。
- 静的な gain / pan の既存の graph-swap ランプは残す。該当するオートメーションが存在するパラメータだけを、サンプルの値で上書きする。
- UI は今回の対象外のため変更していない。エンジン側の書き込みの配線だけを実装した。UI からの gesture の発火は対象外である。

## 変更ファイル

- `crates/float-core/src/project.rs`
- `crates/float-core/src/command.rs`
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-engine/src/event.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-engine/tests/scheduled_events.rs`
- `crates/float-persist/src/lib.rs`
- `crates/float-persist/src/schema.rs`
- `crates/float-persist/tests/persistence.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/tool_api.rs`
- `docs/reports/0067_gain_pan_automation_curve_report.md`

## 実行コマンドと結果

- `cargo build`：合格（dev profile）
- `cargo clippy --workspace -- -D warnings`：合格（warning 0）
- `cargo fmt --check`：合格
- `cargo test`：合格
  - workspace の全テストが成功
  - `float-engine/tests/playback_phase0.rs`：52 passed / 2 ignored。ignored は既存の release-only の計測テスト
  - `float-persist/tests/persistence.rs`：12 passed
  - `float-tools/tests/tool_api.rs`：35 passed
- `git diff --check`：合格

## 追加した中核のテスト

- `track_fader_and_pan_automation_change_rendered_mix_sample_by_sample`
  - Fader の dB オートメーションが、出力の振幅をサンプルごとに変えることを確認した。
  - Pan オートメーションが左から右へ定位を変え、区間の値が既存のパン則へ反映されることを確認した。
  - 同じレンダリングを、メモリ確保の監視（allocation guard）の内側で実行し、違反 0 を確認した。
- `automation_value_at_applies_linear_hold_and_bezier_shapes`
  - Linear の中点、Hold の右の点の直前と右の点、Bezier の正と負の tension の形状の違いを確認した。
- `cubic_ease_is_finite_monotonic_and_preserves_endpoints`
  - tension が `-1..=1`、0、NaN のフォールバックで、端点、有限性、単調性を確認した。
- `track_automation_curve_command_is_undoable_and_uses_musical_lane_default`
  - トラックの target の解決、Musical の既定、curve の設定、取り消しによる旧 Linear への復元を確認した。
- `schema_four_automation_without_kind_or_curve_migrates_to_plugin_linear`
  - 旧 target と旧 point の後方互換ロードを確認した。
- `phase4_midi_commands_are_published` の schema 回帰を拡張した。
  - トラックの target の規約、任意の curve、point index、Bezier の schema を確認した。

## 残課題

- 0067 の core / engine / persist / schema / MCP の受け入れ条件に、残課題はない。
- パラメータのピッカー、カーブの編集と描画、書き込みの gesture などの UI は、設計書の今回の対象外の判断により未変更である。
