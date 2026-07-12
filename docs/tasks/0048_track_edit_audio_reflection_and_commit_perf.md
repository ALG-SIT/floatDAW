# 0048: 編集コマンドの音声反映保証とコミット確定時の重さ解消

担当: Codex。検証厳密性が要求されるタスク。**再現テストを先に書き、red→green を確認すること。**

## 背景 (ユーザー実機報告)

1. トラック音量などの変更を「確定」した瞬間に非常に重くなる。波形などが再描画されている。
2. オーディオクリップの分割 (split) などの編集を行っても、再生音声に正しく反映されない。

## Part A: コミット確定時のパフォーマンス

事前調査で判明した構造 (これを起点に検証・修正):

### A-1. revision 変更で全ピークキャッシュを破棄している

`apps/desktop/src/Timeline.tsx`:

```ts
useEffect(() => {
  peaksRef.current.clear();
  pendingPeaksRef.current.clear();
  rendererRef.current?.clearPeaks();
}, [revision]);
```

あらゆるコマンド確定 (set_track_param の volume 含む) が revision を上げるため、
毎コミットで全クリップの `query_peaks_with_coverage` IPC 再取得 + WebGL テクスチャ再アップロードが走る。
ピークデータは media_id + source範囲 + bins のみで決まり、revision に依存しない
(メディアは BLAKE3 content-addressed で不変)。

修正方針:
- revision による全クリア effect を削除する。
- `loadVisiblePeaks` は既に cached の startFrame/endFrame/bins を比較して再取得判断をしているので、
  クリップの source 範囲が変わった場合 (trim/split) は自然に再取得される。
- 現在の tracks に存在しなくなった clip_id のエントリを GC する (削除・split による旧ID)。
  renderer 側 (`WebGL2Renderer`) にも clip 単位の削除 API が必要なら追加する。
- メモリ上限が必要なら簡易 LRU (エントリ数上限) でよい。

### A-2. 毎コミットの refresh が重い呼び出しを含む

`apps/desktop/src/App.tsx` の `refresh()` は毎コミットで
`query_state` + `list_drafts` + `semantic_summary` + `get_parameter_metadata` を実行する。
`semantic_summary` は facade で semantic similarity search + diversify (ML worker 経路) を毎回実行しており重い。

修正方針:
- `semantic_summary` と `get_parameter_metadata` は 初回ロード時 / `drafts_changed` イベント時 /
  エフェクト構成変更時 のみ再取得する (通常コミットでは呼ばない)。
- `query_state` 自体 (get_track_detail×N + history 100件) の所要時間も計測し、
  支配的ならば軽量化案 (history 件数削減、track detail の差分化など) をレポートに記載。
  実装するかは所要時間の実測で判断してよい。

### A の受け入れ条件

- フェーダー/ノブ確定時にピーク再取得 (query_peaks IPC) が 1件も発生しないことを
  vitest (Timeline のピークキャッシュ層をユニット化) で保証する。
- split/trim 後は影響クリップのみ再取得されること。
- 既存テスト (vitest / cargo test) 全通過。

## Part B: 編集コマンドの音声反映保証 (split ほか)

症状: クリップ分割後の再生音声が分割結果を反映しない (実機報告)。

事前調査の結論: コード読解上は `EngineService::apply_batch` が structural コマンドで
再 compile + publish しており、`apply_split_clip` / `CompiledClip::render_sample` の
source_start オフセット処理も正しく見える。**原因は未特定。思い込みで直さず、まず再現テストで特定すること。**

### 手順

1. 失敗する再現テストを書く (float-engine の統合テスト or src-tauri/tests/facade_flow.rs 拡張):
   - 既知波形 (例: 単調増加ランプ) のメディアを持つクリップを配置 → `render_current` でベースライン取得。
   - `split_clip` 適用 → 再レンダーし、(a) 左クリップ範囲が不変、(b) 右クリップ範囲が
     source_start オフセット後の正しい内容、(c) 分割点前後の連続性、を assert。
   - 同様に move_clip / trim_clip (start・end) / delete_clip / set_fade / set_clip_gain の各編集後レンダー検証。
2. オフラインレンダーで再現しない場合、RT 経路を疑う:
   - publish 後の SharedCell 読み出し世代 (graph_swaps)、再生中スワップ、
     transport 位置とグラフ世代の整合、`update_parameters` の誤适用がないか。
   - RT コールバック相当を `render_block` 直叩きで模擬するテストを書く。
3. UI→Tauri→serde 境界も検証: フロントが送る
   `{ kind: "split_clip", payload: { clip, right_clip, at: { type: "samples", value } } }` が
   float_core::Command に正しくデシリアライズされるかのラウンドトリップテスト。
4. 特定した原因を修正し、テストを green にする。

### B の受け入れ条件 (ゲート: ここが未達なら partial = failure)

- 再現テストが存在し、修正前の状態で fail することをコミット履歴 or レポートで示す。
- move/split/trim/delete/set_fade/set_clip_gain の全編集が
  オフラインレンダーと RT 相当経路の両方で音声反映されることをテストで保証。
- 原因が UI 側 (シリアライズ・コマンド生成) だった場合も同様にテストで固定する。

## 共通の検証 (全部実行し、結果をレポートに記載)

- `cargo build` / `cargo clippy -- -D warnings` / `cargo fmt --check` / `cargo test`
- `apps/desktop`: `npx tsc -b` / `npm run build` / `npx vitest run`

## 成果物

- 修正コード + テスト
- `docs/reports/0048_track_edit_audio_reflection_and_commit_perf_report.md` (日本語):
  特定した根本原因、修正内容、テスト一覧、検証コマンドの実行結果、残課題。
