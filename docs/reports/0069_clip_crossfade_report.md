# 0069 クリップ重なり自動クロスフェード 実装報告

## 使用モデル

- OpenAI Codex (GPT-5)

## 実施結果

`SetCrossfade` コマンド、重なり検証、等パワー再生、単一履歴Undo、MCP command schema を実装した。中核受け入れ条件である重なり境界の連続性、重なり全域の等パワー、設定・解除それぞれの単一Undoは、Core/Engineの専用テストで確認済み。UIおよび対象外ロジックは変更していない。

## 実施内容

### Command / Core

- `CommandKind::SetCrossfade` と `SetCrossfade { track, left_clip, right_clip, len, curve }` を公開コマンド語彙へ追加した。
- 同一トラック上の2本がオーディオクリップであり、左が先に開始し右より後に終了しないこと、時系列で隣接すること、正の重なりがあることを検証する。
- 非ゼロ `len` は左右クリップの両方で重なり全長と同じサンプル数へ解決される場合だけ受理する。1サンプル重なりは0/1両端を表現できないため拒否する。
- 1コマンドで `left.fade_out` と `right.fade_in` を同時に設定する。`len = 0` は同じ2辺を同時に解除する明示契約とした。
- `curve` をJSONで省略した場合は `EqualPower` とし、クロスフェードの既定を等パワーにした。
- Structured diff は左右2クリップのbefore/afterを記録し、影響エンティティ数を2とする。既存のsnapshot historyにより1コマンド/1バッチが1履歴エントリとしてUndo/Redoされる。

### Engine / 等パワーDSP

- 既存のクリップ別同時ミックス経路を維持し、左右クリップに設定したフェードを重なり区間で共存させる。
- 離散フェードの進捗を `index / (samples - 1)` に変更し、フェードインを厳密な0→1、フェードアウトを厳密な1→0とした。これにより重なり直前/開始、終了/直後の境界値が一致する。
- `EqualPower` のフェードインは `sin(t * π/2)`、フェードアウトは逆進捗により `cos(t * π/2)` となり、全重なりサンプルで二乗和が1になる。
- コンパイル済みフェードに固定サイズの算術だけを追加した。RT callback内の確保はなく、allocation guardで違反0を確認した。

### Schema / MCP

- `PublishedCommandSchema` と capability catalog に `SetCrossfade` を追加した。
- `COMMAND_SCHEMA_VERSION` を9から10へ更新した。
- 単一の `set_crossfade` command envelope、左右clip field、equal-power curveが公開schemaへ現れる回帰テストを追加した。
- クロスフェードは既存 `ClipFades` だけに永続化されるため、project schemaの変更は不要と判断した。

## 主な設計判断

- クロスフェードは暗黙の配置副作用にせず、仕様どおり明示Commandにした。
- クロスフェード区間を重なり全長に限定した。部分長を許すと重なり中央で両クリップがフルゲインになり、等パワー契約が崩れるためである。
- 解除専用コマンドは増やさず、既存 `SetFade` の `None` と同様の意味をゼロ長に持たせ、設定・解除を同一Command型かつ各1Undoにした。
- 個別フェードの端点計算も修正した。クロスフェードだけを特別扱いせず、永続モデルどおり通常フェードと同じEngine経路で再生しながら境界連続性を保証するためである。
- Musical durationは左右それぞれの配置からサンプル解決し、両方が実際の重なりサンプル数に一致する場合だけ受理する。テンポ境界をまたぐ曖昧な組合せは安全側で拒否する。

## 追加した中核テスト

- `set_and_clear_crossfade_each_round_trip_in_one_undo`
  - 左fade-out/右fade-inの同時設定、2クリップdiff、Undo/Redo完全復元、ゼロ長解除と1回Undoによる設定状態復元を確認。
- `crossfade_rejects_gaps_non_adjacent_pairs_and_partial_lengths`
  - 非重なり、間に別クリップがある組合せ、重なり全長未満を型付き検証エラーで拒否することを確認。
- `crossfade_json_defaults_to_equal_power`
  - `curve` 欠落JSONを `EqualPower` として読み込むことを確認。
- `clip_crossfade_is_smooth_equal_power_and_rt_allocation_free`
  - 左clipを `(1, 0)`、右clipを `(0, 1)` のステレオ定数信号としてレンダーし、重なり開始 `(1, 0)`、終了 `(0, 1)`、直前/直後との境界連続性を確認。
  - 重なり16サンプルすべてで `left² + right² = 1`（許容誤差 `2e-6`）を確認。
  - 隣接サンプルのゲイン変化が滑らかであること、およびRT callback allocation violation 0を確認。
- `schema_v10_publishes_crossfade_as_one_command_envelope`
  - MCP公開schemaとversion 10の回帰を確認。

## 変更ファイル

- `crates/float-core/src/command.rs`
- `crates/float-core/tests/clip_crossfade_0069.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/tool_api.rs`
- `docs/reports/0069_clip_crossfade_report.md`

## 実行コマンドと結果

- `cargo build`: PASS (`dev` profile、17.19s)
- `cargo clippy --workspace -- -D warnings`: PASS（警告0、10.00s）
- `cargo fmt --check`: PASS
- `cargo test`: PASS（workspace全テスト、失敗0）
  - `clip_crossfade_0069`: 3 passed
  - `playback_phase0`: 53 passed / 2 ignored。ignoredは既存のrelease-only measurement test。
  - `tool_api`: 36 passed
- `git diff --check`: PASS

## 残課題

- 0069のcore/engine/schema/MCP受け入れ条件に残課題なし。
- UI操作はタスク対象外のため変更していない。

## git status --short 要約

- 本タスクのtracked変更はCore/Engine/Toolsの5ファイル。
- 本タスクの新規untrackedファイルはCoreテストと本報告書の2ファイル。
- 作業開始前から存在した `.floatdaw/`、`autosave/`、`manifests/`、`project.json`、`tmp/*` のuntracked filesには触れていない。
- 検証中に別プロセス由来で追加された `tmp/agy_0072b.log` も対象外として触れていない。
- commit / push / reset / cleanは実行していない。

## git diff --stat 要約

- tracked実装差分は5 files changed, 348 insertions(+), 10 deletions(-)。
- 新規Coreテスト177行と本報告書96行はuntrackedのため `git diff --stat` 集計外。
