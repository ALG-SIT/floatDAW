# 0067 トラック gain/pan オートメーション + カーブ形状 実装報告

## 使用モデル

- OpenAI Codex (GPT-5)

## 実施結果

設計書 `docs/design/0067_gain_pan_automation_curve.md` を正典として、0067 の core / engine / persist / schema / MCP 範囲を実装した。中核受け入れ条件であるトラック Volume/Pan オートメーションの再生反映、カーブ形状の `value_at` 反映、旧プロジェクトの後方互換ロードはいずれも数値・レンダリング・移行テストで確認済み。

## 実施内容

### データモデルと後方互換

- `AutomationTarget` を `Plugin { .. }` / `TrackFader { track }` / `TrackPan { track }` のタグ付き enum に変更した。
- カスタム `Deserialize` により、旧来の tag 無しフラット target を `Plugin` として読み込む。
- `AutomationTarget::default()` は nil instance の `Plugin` を返し、既存 placeholder の意味を維持した。
- `CurveShape` (`Linear` / `Hold` / `Bezier { tension }`) を追加し、`AutomationPoint.curve` を `#[serde(default)]` で追加した。curve 欠落時は `Linear` になる。
- ネイティブ・トラックレーンはプラグイン差し替え時に orphan 化せず、再接続処理でも active を維持する。

### Command 層

- `AddAutomationPoint.curve: Option<CurveShape>` を追加し、省略時を `Linear` とした。
- `SetAutomationCurve` を `{ target, point_index, curve }` に実体化した。
- `track:<uuid>:fader` / `track:<uuid>:pan` を解決し、対象トラック上に active lane を作成する。新規ネイティブレーンの timebase は設計どおり Musical 既定。
- Pan 値域、有限値、Bezier tension の有限性、対象トラック、point index を Command の既存検証経路で検査する。
- `SetAutomationCurve` の undo は既存の snapshot undo により旧 curve を正確に復元し、専用テストで確認した。

### エンジン / RT 経路

- compiled point に `CurveShape` を保持し、`value_at` で Linear / Hold / Bezier を区間ごとに評価する。
- Bezier は tension を `[-1, 1]` に clamp し、線形と3次 ease-in/ease-out の単調な線形ブレンドで評価する。非有限 tension も線形へフォールバックし、NaN を生成しない。
- トラックごとの compiled Fader/Pan automation を追加し、Audio/MIDI、外部プラグイン後、Bus、Master、worker parallel path の全ミックス適用点へタイムライン sample を渡した。
- Fader は既存 `db_to_gain`、Pan は既存の左右減衰則を再利用する。
- compiled track automation は既存 automation と同じ atomic `write_state` / `manual_value` を使用し、`RtEvent::SetParam` の optional write から Touch/Latch/Suspend/Resume を配線した。
- レンダリング中の確保はなく、追加したトラック automation レンダリングテストおよび既存 allocation-free テスト群が通過した。

### 永続化 / MCP schema

- `float-persist::SCHEMA_VERSION` を 4 から 5 に更新し、schema 1～4 のロードを引き続き許可した。
- schema 4 の tag 無し target・curve 無し point を `Plugin`・`Linear` へ移行する回帰テストを追加した。
- `float-tools::COMMAND_SCHEMA_VERSION` を 8 から 9 に更新した。
- `AddAutomationPoint` / `SetAutomationCurve` の curve fields と track target 規約が公開 JSON Schema に現れることを回帰テストで確認した。

## 主な設計判断

- curve の意味は左点から右点までの区間形状とし、Hold は右点の直前まで左値を保持し、右点上では右値になる。
- Bezier は RT 安全性と単調性を優先し、正 tension を ease-in、負 tension を ease-out とする3次写像に限定した。`tension = 0` は厳密に線形。
- static gain/pan の既存 graph-swap ramp は残し、該当 automation が存在するパラメータだけを sample 値で上書きする。
- UI はタスクの変更禁止範囲に従い変更していない。write のエンジン配線のみ実装し、UI gesture 発火は対象外のままとした。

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

- `cargo build`: PASS (`dev` profile、24.47s)
- `cargo clippy --workspace -- -D warnings`: PASS (警告 0、9.48s)
- `cargo fmt --check`: PASS
- `cargo test`: PASS
  - workspace 全テスト成功。
  - `float-engine/tests/playback_phase0.rs`: 52 passed / 2 ignored。ignored は既存 release-only measurement test。
  - `float-persist/tests/persistence.rs`: 12 passed。
  - `float-tools/tests/tool_api.rs`: 35 passed。
- `git diff --check`: PASS

## 追加した中核テスト

- `track_fader_and_pan_automation_change_rendered_mix_sample_by_sample`
  - Fader の dB automation が出力振幅をサンプルごとに変えることを確認。
  - Pan automation が左から右へ定位を変え、区間値が既存パン則へ反映されることを確認。
  - 同レンダリングを allocation guard 内で実行し、違反 0 を確認。
- `automation_value_at_applies_linear_hold_and_bezier_shapes`
  - Linear 中点、Hold の右点直前と右点、Bezier 正負 tension の形状差を確認。
- `cubic_ease_is_finite_monotonic_and_preserves_endpoints`
  - tension `-1..=1`、0、NaN fallback で端点・有限性・単調性を確認。
- `track_automation_curve_command_is_undoable_and_uses_musical_lane_default`
  - track target 解決、Musical 既定、curve 設定、undo による旧 Linear 復元を確認。
- `schema_four_automation_without_kind_or_curve_migrates_to_plugin_linear`
  - 旧 target と旧 point の後方互換ロードを確認。
- `phase4_midi_commands_are_published` の schema 回帰を拡張
  - track target 規約、optional curve、point index、Bezier schema を確認。

## 残課題

- 0067 の core/engine/persist/schema/MCP 受け入れ条件に残課題なし。
- パラメータピッカ、カーブ編集・描画、write gesture などの UI は設計書の今回対象外判断どおり未変更。

## git 状態要約

- 実装による tracked 変更: 12 files modified。
- 本報告書: untracked の新規ファイルとして追加。
- 作業開始前から存在した `.floatdaw/`、`autosave/`、`manifests/`、`project.json`、`tmp/*` の untracked files には触れていない。
- commit / push / reset / clean は実行していない。

## git diff --stat 要約

- 報告書作成前の tracked 実装差分: 12 files changed, 798 insertions(+), 145 deletions(-)。
- `git diff --stat` は untracked の本報告書を集計しない。
