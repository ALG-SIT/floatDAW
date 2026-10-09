# 0069 クリップ重なり自動クロスフェード 実装報告

## 実施結果

`SetCrossfade` コマンド、重なり検証、等パワー再生、単一履歴の取り消し（Undo）、MCP コマンド schema を実装した。中核の受け入れ条件である重なり境界の連続性、重なり全域の等パワー、設定・解除それぞれの単一の取り消しは、Core / Engine の専用テストで確認した。UI と対象外のロジックは変更していない。

## 実施内容

### Command / Core

- `CommandKind::SetCrossfade` と `SetCrossfade { track, left_clip, right_clip, len, curve }` を公開コマンド語彙へ追加した。
- 同一トラック上の 2 本がオーディオクリップであり、左が先に開始し右より後に終了しないこと、時系列で隣接すること、正の重なりがあることを検証する。
- 非ゼロの `len` は、左右クリップの両方で重なり全長と同じサンプル数へ解決される場合だけ受理する。1 サンプルの重なりは 0 / 1 の両端を表現できないため拒否する。
- 1 コマンドで `left.fade_out` と `right.fade_in` を同時に設定する。`len = 0` は同じ 2 辺を同時に解除する明示的な契約とした。
- `curve` を JSON で省略した場合は `EqualPower` とし、クロスフェードの既定を等パワーにした。
- 構造化された diff は左右 2 クリップの変更前と変更後を記録し、影響エンティティ数を 2 とする。既存のスナップショット履歴により、1 コマンド / 1 バッチが 1 履歴エントリとして取り消し・やり直しされる。

### Engine / 等パワー DSP

- 既存のクリップ別の同時ミックス経路を維持し、左右クリップに設定したフェードを重なり区間で共存させる。
- 離散フェードの進捗を `index / (samples - 1)` に変更し、フェードインを厳密な 0 → 1、フェードアウトを厳密な 1 → 0 とした。これにより、重なり直前と開始、終了と直後の境界値が一致する。
- `EqualPower` のフェードインは `sin(t * π/2)`、フェードアウトは逆進捗により `cos(t * π/2)` となり、全重なりサンプルで二乗和が 1 になる。
- コンパイル済みフェードに固定サイズの算術だけを追加した。RT コールバック内の確保はなく、メモリ確保の監視（allocation guard）で違反 0 を確認した。

### Schema / MCP

- `PublishedCommandSchema` と capability カタログに `SetCrossfade` を追加した。
- `COMMAND_SCHEMA_VERSION` を 9 から 10 へ更新した。
- 単一の `set_crossfade` コマンドの envelope、左右のクリップのフィールド、equal-power の curve が公開 schema へ現れる回帰テストを追加した。
- クロスフェードは既存の `ClipFades` だけに永続化されるため、project schema の変更は不要である。

## 主な設計判断

- クロスフェードは暗黙の配置の副作用にせず、明示的なコマンドにした。
- クロスフェード区間を重なり全長に限定した。部分長を許すと、重なりの中央で両クリップがフルゲインになり、等パワーの契約が崩れるためである。
- 解除専用のコマンドは増やさず、既存の `SetFade` の `None` と同様の意味をゼロ長に持たせた。これにより、設定と解除を同一のコマンド型かつ各 1 回の取り消しで扱える。
- 個別フェードの端点計算も修正した。クロスフェードだけを特別扱いせず、永続モデルどおり通常のフェードと同じ Engine の経路で再生することで、再生中も境界の連続性を保証するためである。
- Musical の duration は、左右それぞれの配置からサンプルへ解決し、両方が実際の重なりサンプル数に一致する場合だけ受理する。テンポ境界をまたぐ曖昧な組み合わせは、安全側で拒否する。

## 追加した中核テスト

- `set_and_clear_crossfade_each_round_trip_in_one_undo`
  - 左のフェードアウトと右のフェードインの同時設定、2 クリップの diff、取り消しとやり直しによる完全な復元、ゼロ長での解除と 1 回の取り消しによる設定状態の復元を確認。
- `crossfade_rejects_gaps_non_adjacent_pairs_and_partial_lengths`
  - 非重なり、間に別クリップがある組み合わせ、重なり全長未満を型付きの検証エラーで拒否することを確認。
- `crossfade_json_defaults_to_equal_power`
  - `curve` が欠落した JSON を `EqualPower` として読み込むことを確認。
- `clip_crossfade_is_smooth_equal_power_and_rt_allocation_free`
  - 左クリップを `(1, 0)`、右クリップを `(0, 1)` のステレオ定数信号としてレンダーし、重なり開始 `(1, 0)`、終了 `(0, 1)`、直前と直後との境界連続性を確認。
  - 重なり 16 サンプルすべてで `left² + right² = 1`（許容誤差 `2e-6`）を確認。
  - 隣接サンプルのゲイン変化が滑らかであること、および RT コールバックのメモリ確保の違反 0 を確認。
- `schema_v10_publishes_crossfade_as_one_command_envelope`
  - MCP の公開 schema と version 10 の回帰を確認。

## 変更ファイル

- `crates/float-core/src/command.rs`
- `crates/float-core/tests/clip_crossfade_0069.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/tool_api.rs`
- `docs/reports/0069_clip_crossfade_report.md`

## 実行コマンドと結果

- `cargo build`: PASS（`dev` profile、17.19s）
- `cargo clippy --workspace -- -D warnings`: PASS（警告 0、10.00s）
- `cargo fmt --check`: PASS
- `cargo test`: PASS（workspace 全テスト、失敗 0）
  - `clip_crossfade_0069`: 3 passed
  - `playback_phase0`: 53 passed / 2 ignored。ignored は既存のリリースビルド専用の計測テスト。
  - `tool_api`: 36 passed
- `git diff --check`: PASS

## 残課題

- 0069 の core / engine / schema / MCP の受け入れ条件に残課題はない。
- UI の操作は今回の対象外のため、変更していない。
