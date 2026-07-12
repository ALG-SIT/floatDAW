# 0050: 実機バグ: 分割後の右クリップ非表示 / クリップ移動が音に反映されない

担当: Codex。**思い込みで直さず、必ず再現テストで根本原因を特定してから修正すること (red→green 記録必須)。**

## 症状 (ユーザー実機報告、0048/0049 実装後のビルド)

1. 再生ヘッド位置でクリップを分割すると、後半 (右) クリップがアレンジメントに表示されない。
2. クリップ (トラック上のリージョン) の位置を動かしても、再生音声に反映されない。

## 事前調査で確認済みの事実 (再確認不要)

- エンジン単体: split/move/trim/fade/gain/delete は offline レンダーと
  `take_rt_processor()` (ワーカープール無し) の RT 経路で正しく反映される
  (`engine_service_flow.rs::committed_audio_edits_are_reflected_offline_and_in_the_live_rt_graph`)。
- UI が送る split JSON は `float_core::Command` と正しくラウンドトリップする (facade_flow.rs)。
- `apply_split_clip` は右クリップを track.clips に insert しており、
  `get_track_detail` は全クリップをそのまま返す。

## 有力容疑 (優先順に検証)

### 容疑1: 0049 の resolveOverlaps がクリップ移動バッチに delete_clip を混ぜ、
### App.onApplyBatch が batch 全体を confirm_destructive に回して失敗/無視される

`Timeline.tsx` の move 確定は `[...primaryCmds, ...overlapCmds]` を1バッチで送る。
overlapCmds に delete_clip が含まれると `App.tsx` の
`hasDelete → invoke("confirm_destructive")` 経路に入る。実機でダイアログが出ない /
拒否扱いになると **移動そのものが未コミット** になる (症状2と整合)。
`commands.rs` の confirm_destructive 実装 (ダイアログスレッド/ACL) を検証すること。

### 容疑2: resolveOverlaps の境界判定が split 直後の隣接クリップを誤爆する

split 直後は left.end == right.start で隣接する。`existing.end <= activeStart` /
`existing.start >= activeEnd` の等号境界、および quantize 後の start ずれで、
隣接が「重なり」と誤判定され **右クリップに delete_clip / trim_clip(len<=0)** が
生成されないか。len 0 以下の trim や不正コマンドがバッチ全体を CommandBus 側で
reject し、見かけ上「何も反映されない」になる可能性も検証。
また move 以外 (split 確定・paste・duplicate) の経路で resolveOverlaps が
意図せず走らないか確認。

### 容疑3: 実機の RT はワーカープール経路 (`take_rt_processor_with_worker_pool`)

0048 のRTテストはワーカープール無し。実機 (Mac Studio, 並列トラック) では
`worker_loop` が graph generation を比較して描画する。構造編集で publish された
新グラフへの世代切替がワーカー側で正しく追従するか、
**ワーカープール有効の統合テスト**で split/move 反映を検証すること
(`pool.try_render` 失敗時の単スレッドフォールバック含む)。

### 容疑4: フロント表示層

右クリップが state に存在するのに描画されない場合:
timeline-region-layer の div 生成、clipToPixels、peakCache GC、
WebGL2Renderer.deletePeaks の誤削除を疑う。
**App/Timeline のコンポーネントテスト (vitest + mock invoke)** で
「split 適用 → 2 クリップの region が描画される」を再現すること。

## 手順

1. まず容疑1/2 を純関数テスト + コンポーネントテストで再現 (red)。
2. 次に容疑3 のワーカープール有効 RT テストを追加。
3. 特定した根本原因を修正 (症状1と2が同一根本原因の可能性が高い点に留意:
   「非表示の右クリップが鳴り続ける」ことが症状2の聴感原因かもしれない)。
4. 修正後、split 直後の隣接クリップが移動・再分割・undo/redo でも壊れないことをテストで固定。

## 受け入れ条件 (ゲート: partial = failure)

- 症状1・2 それぞれの根本原因が再現テストで特定され、レポートに red→green 記録がある。
- 隣接クリップ (end == start) は重なり扱いされないことがテストで固定されている。
- delete_clip を含む複合バッチ (move+overlap解決) の UX 方針が実装されている:
  自動 overlap 解決による delete/trim は「ユーザーが明示した削除」ではないため、
  確認ダイアログなしで適用できる安全な設計に改める
  (例: 完全被覆時も delete ではなく len 最小化 trim にする、または
  facade に「UI 内部整合バッチ」用の確定済み destructive 経路を追加し ACL/監査に記録)。
  選択した方針と理由をレポートに明記。
- ワーカープール有効 RT テストで構造編集の音声反映が保証されている。

## 検証 (全部実行し、結果をレポートに記載)

- `cargo build` / `cargo clippy -- -D warnings` / `cargo fmt --check` / `cargo test`
- `apps/desktop`: `npx tsc -b` / `npm run build` / `npx vitest run`

## 成果物

- 修正コード + テスト
- `docs/reports/0050_split_right_clip_missing_and_move_audio_report.md` (日本語):
  両症状の根本原因、修正内容、UX 方針の判断理由、テスト一覧、検証結果、残課題。
