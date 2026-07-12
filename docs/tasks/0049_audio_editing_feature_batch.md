# 0049: オーディオ編集・トラック操作の機能拡充バッチ

担当: Antigravity。実装の幅が要求されるタスク。0048 (音声反映・パフォーマンス修正) の後に着手。

## 原則

- 全操作は必ず `Command` 単型 + `CommandBus` を経由する (undo/redo・履歴・AI権限が自動で成立する)。
  複合操作は UI 側で複数コマンドの `Batch` として生成する。
- 新コマンド追加時は: `CommandKind` / `command_capability` / `is_structural` / apply / invert(undo) /
  StructuredDiff / serde 形 / MCP ツール層 (float-tools) までワンセットで揃える。
- RT スレッドでは割り当て・ロック・I/O 禁止。既存の compile→publish パターンに従う。

## 必須機能 (受け入れゲート: 4つすべて。partial = failure)

### 1. ループ再生 (loop region)

- transport に loop { enabled, start_sample, end_sample } を追加 (runtime-only、プロジェクト状態外)。
- RT 再生位置が end に達したら start へラップ。ラップ境界でクリックノイズが出ないこと
  (ブロック内分割レンダーで対応)。
- Tauri command `transport_control` に set_loop アクションを追加。
- UI: タイムラインのルーラーをドラッグでループ範囲設定、ループ ON/OFF ボタン、範囲の可視化。
- テスト: ラップ境界を跨ぐ render_block 相当のユニットテスト。

### 2. トラック並べ替え (ReorderTrack)

- 新コマンド `ReorderTrack { track, to_index }` を float-core に追加 (structural、safe)。
- undo/redo・StructuredDiff 対応。graph 再コンパイルで音声順序も追従。
- UI: トラックヘッダーのドラッグ&ドロップ (最低限、上下移動ボタンでも可だが D&D を推奨)。
- テスト: コマンド適用/undo のプロパティテスト、並べ替え後レンダー不変 (音は順序に依存しないこと) の確認。

### 3. クリップ重なりの自動トリム (overlap handling)

- 現状: move_clip / add_clip で同一トラック上のクリップが重なったまま二重再生される。
- 標準 DAW 挙動に合わせ、移動・複製・ペーストの確定時に重なる既存クリップを
  trim_clip / delete_clip / split_clip の組で解消する Batch を UI 側で生成する
  (`arrangementEditing.ts` に純粋関数 `resolveOverlaps(tracks, movedClips) -> Command[]` を追加し vitest でテスト)。
- 完全被覆は delete、部分重なりは trim、中抜きは split+trim。
- ドラッグプレビュー中も重なり結果が視覚的にわかること (簡易でよい)。

### 4. クロスフェード

- 選択した隣接 2 クリップ (同一トラック・境界が接する/重なる) に対して
  「Crossfade」コンテキストメニュー項目を追加。
- 実装は set_fade 2 発の Batch (左に fade_out、右に fade_in、equal_power 既定、長さは重なり幅 or 10ms 既定)。
- 重なりがない場合は境界を中心に既定長で適用。
- vitest: クロスフェード Batch 生成の純粋関数テスト。

## 任意機能 (必須完了後、工数が許す範囲で。着手しない場合は理由をレポートに記載)

- スナップ粒度の拡張: 1/2, 1/4, 1/8, 1/16 音符 + ゼロクロススナップ (トリム/分割時)。
- 複数選択クリップの一括トリム。
- 波形の縦ズーム (トラック高さ変更 or 波形ゲイン表示倍率)。
- 選択範囲の Fit (Shift+F は全体 Fit のまま、選択 Fit を追加)。
- クリップ正規化 (メディア非破壊: ピーク解析から clip gain を自動設定する Batch)。

## 検証 (全部実行し、結果をレポートに記載)

- `cargo build` / `cargo clippy -- -D warnings` / `cargo fmt --check` / `cargo test`
- `apps/desktop`: `npx tsc -b` / `npm run build` / `npx vitest run`

## 成果物

- 実装コード + テスト
- `docs/reports/0049_audio_editing_feature_batch_report.md` (日本語):
  実装した機能一覧と使い方、新コマンドの仕様、テスト一覧、検証結果、未着手項目と理由。
