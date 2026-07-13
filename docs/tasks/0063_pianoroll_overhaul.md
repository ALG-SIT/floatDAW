# 0063 ピアノロール刷新

## 目的
現在 `apps/desktop/src/App.tsx` 内にある原始的な PianoRoll (グリッド行+ボタン操作) を、
主要DAW水準のマウス編集可能な専用エディタに刷新する。

## 背景 (Claude調査済みの現状)
- 既存実装: App.tsx 内 `function PianoRoll({ clip, busy, onApplyBatch })` (497行付近)。
  ノートは行リスト表示で、ドラッグ編集不可。
- 使用可能な既存Command: `AddNotes` / `DeleteNotes` / `MoveNotes` / `ResizeNotes` /
  `SetNoteVelocity` / `QuantizeNotes` / `TransposeNotes` / `HumanizeNotes` /
  `LegatoNotes`。serde表現は `apps/desktop/src/types.ts` と
  `crates/float-core/src/command.rs` を確認してミラーすること。
- スナップ設定・テンポマップ連携は 0060 実装の既存機構 (Timeline のsnap) を再利用。
- i18n は `apps/desktop/src/locales/` の4ロケール、型でキー一致強制。

## 実装対象
新規ファイル `apps/desktop/src/PianoRoll.tsx` (+必要なら補助モジュール) に抽出の上:
1. 左端に鍵盤列 (白鍵/黒鍵、C表記、クリックで試聴は不要)
2. ノート編集:
   - 空白ドラッグ or ダブルクリックでノート作成 (直前のノート長を既定長に)
   - ノート本体ドラッグで移動 (ピッチ+時間、スナップ追従、Alt でスナップ一時無効)
   - ノート右端ドラッグでリサイズ
   - クリック選択 / Shift+クリック追加選択 / 空白ラバーバンドで複数選択
   - Delete で削除、Cmd+D で複製、矢印キーで移動 (上下=半音、Shift+上下=オクターブ)
3. velocityレーン (下部): バー表示、ドラッグで変更 (選択ノート一括)
4. ズーム (水平/垂直) とスクロール。再生中はプレイヘッド追従 (既存Timelineの
   follow 挙動と同じトグルに従う)
5. 既存の Quantize/Transpose/Humanize/Legato 操作は選択ノート対象のツールバーに整理
6. 全編集は既存 onApplyBatch 経由の command batch で適用し、undo/redo が機能すること
7. i18n: 新規文言は4ロケール全てに追加。既存 `piano.*` キーは再利用・整理可

## 変更可能範囲
- 新規: `apps/desktop/src/PianoRoll.tsx` ほか補助ファイル、テスト
- `apps/desktop/src/App.tsx`: 既存 PianoRoll 関数の削除と新コンポーネント呼び出しへの
  置換、および import 修正のみ (他区画への変更禁止)
- `apps/desktop/src/locales/*`, `styles.css`
- **変更禁止**: `apps/desktop/src/Timeline.tsx`、`components/TrackHeader.tsx`
  (並行タスク0062が編集中)、`crates/` 全域、`src-tauri/` 全域

## 受け入れ条件 (全て必須)
1. マウスのみでノートの作成→移動→リサイズ→velocity調整→削除の一連の編集が完結
2. ラバーバンド選択+一括操作 (移動/削除/velocity/quantize) が動作
3. 全編集がundo/redoで正しく巻き戻る
4. `cd apps/desktop && npx tsc -b && npm run build && npx vitest run` 全緑
5. 座標⇔(tick, key)変換・選択判定・スナップのユニットテストを追加
6. `cargo build` と `cargo test` も回帰確認として実行し全緑

## 禁止事項
- 勝手な commit / push / reset / clean
- 既存の未コミット変更の破壊、無関係な変更
- Command型の新設・変更 (既存語彙のみ使用)
- Timeline.tsx / TrackHeader.tsx への変更 (0062と競合するため絶対禁止)

## 終了時
`docs/reports/0063_pianoroll_overhaul_report.md` に、使用モデル、実装内容、設計判断、
変更ファイル一覧、テスト結果、残課題、`git status --short` と `git diff --stat` の
要約を記載すること。
