# 0069 クリップ重なり自動クロスフェード (core/engine)

担当: Codex (gpt-5.6-sol, high) / 設計責任: Fable
前提: 0067 マージ済 (HEAD)。計画: docs/float_daw_phase6_5_plan.md

## 目的
同一トラック上でオーディオクリップが時間的に重なったとき、重なり区間で等パワーの
クロスフェード (先行クリップの fade-out ↔ 後続クリップの fade-in) を生成・再生し、
つなぎ目のクリックノイズを排除する。全DAW標準機能。

## 背景 (Fable 確認済みの現状)
- Fade 基盤は実装済: `Fade { len, curve: FadeCurve }`、`ClipFades { fade_in, fade_out }`
  (crates/float-core/src/clip.rs:243-282)、`SetFade { clip, edge, fade }`
  (command.rs:572)。エンジンのフェード適用は graph.rs:2241 `fade_gain`。
- 現状、重なりに対する自動クロスフェードは無い (各クリップ独立にフェード適用のみ)。

## 実装方針 (Fable 決定)
- **コマンド駆動**: 自動クロスフェードは Command 経由の明示操作とする (暗黙の副作用に
  しない=Command統一言語の原則)。新コマンド `SetCrossfade { track, left_clip,
  right_clip, len, curve }` を追加 (undo/diff/capability を既存 SetFade と同一クラス)。
  重なりが無い/クリップが隣接しない場合は検証エラー。
  - あるいは既存 `SetFade` の組合せで表現できるなら、まず**重なり検出のクエリAPI**
    (read-only) と、重なり区間長に基づく left.fade_out + right.fade_in の一括バッチ
    生成コマンドとして実装してもよい。どちらでも良いが **undo が1バッチ**であること。
- **等パワー則**: クロスフェードは equal-power (cos/sin) を既定とし、既存 FadeCurve に
  equal-power が無ければ追加。エンジンで重なり区間の合成ゲインが概ね一定パワーになること。
- **エンジン**: 重なり区間で両クリップが同時に鳴り、それぞれのフェードカーブで
  合成される (現行の per-clip fade を重なり時に共存させる)。RT alloc 0 維持。
- schema/MCP: 新コマンド追加なら COMMAND_SCHEMA_VERSION を +1、project schema は
  ClipFades に載るため原則不要 (新フィールド追加時のみ migration)。

## 対象外 / 変更禁止
- MIDI クリップのクロスフェード (オーディオのみ)。UI は本タスク対象外 (最小の read API 可)。
- 0067 automation・0065 send・0064 cycle のロジック変更。
- App.tsx 等 UI 変更。

## 守るべき内部契約
- 全操作 Command 経由、undo は1バッチ。RT スレッド alloc 0。既存 SetFade/クリップ編集
  の回帰を壊さない。

## 受け入れ条件 (中核が閉じないと partial=失敗)
1. 重なる2オーディオクリップにクロスフェードを設定→**再生で重なり区間が滑らかに
   合成**され、境界サンプルの不連続 (クリック) が生じない (数値テストで合成ゲイン検証)。
2. 等パワー則で重なり中央のパワー低下が許容範囲内 (数値テスト)。
3. クロスフェード設定/解除が単一 undo で往復する。
4. `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check &&
   cargo test` 全緑、RT alloc 0。新コマンド追加時は MCP schema 更新+回帰テスト。

## 実行すべき検証 / 運用ルール
- cargo build/clippy -D warnings/fmt --check/test を自分で実行しログ報告。
- 既存の未コミット変更を壊さない。無関係変更なし。commit/push/reset/clean しない。
- 終了時 `docs/reports/0069_clip_crossfade_report.md` を規約形式で作成
  (使用モデル/実施内容/設計判断/変更ファイル/コマンド/テスト結果/残課題/
  git status --short 要約/git diff --stat 要約)。
