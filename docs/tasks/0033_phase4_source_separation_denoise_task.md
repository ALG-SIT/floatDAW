# タスク0033: Phase 4 ソース分離 / ノイズ除去 — オフライン解析ジョブ

担当: **Codex**。前提: 0027(`crates/float-ml` + `apps/ml-worker` の embedding worker / EP / cache、コミット `5093f9e`)。設計書 §5(ml-worker 隔離・EP)/ Phase 4 スコープ「ソース分離・ノイズ除去」。

## 0. スコープと境界(厳守)

ml-worker に**オフライン(非RT)のソース分離 / ノイズ除去ジョブ**を追加する。変更してよいのは `crates/float-ml` と `apps/ml-worker`(と Cargo.lock)のみ。**float-tools / float-core / float-dsp / apps/desktop / float-engine には触れない**(別エージェントが並行で触る)。製品 API 露出は本タスク対象外(将来タスク)。0027 のプロセス/IPC/EP/cache 基盤に載せる。

**核(partial equals failure):**
1. ml-worker に「ノイズ除去(denoise)」ジョブ: 入力オーディオ(PCM / wav パス)→ 処理後オーディオを返す IPC 往復。
2. ml-worker に「ソース分離(source separation)」ジョブ: 入力 → 複数ステム(例: vocal / accompaniment、または 2〜N stem)を返す IPC 往復。
3. 完全に非RT・オフライン。worker クラッシュ/不在で host が壊れない(0027 の degrade を維持)。RT/golden 経路に混入しない。

## 1. モデルの扱い(現実的な割り切り)

実運用の重い分離モデル(Demucs 等)の調達・統合は対象外。**ジョブ経路を実証するための軽量な手法**でよい:
- ノイズ除去: スペクトルゲーティング(STFT → ノイズ床推定 → マスク → ISTFT)等の古典 DSP を worker 内に実装、または最小 ONNX フィクスチャ。
- ソース分離: 単純なスペクトルマスク / 中央定位除去(karaoke 風 L-R 減算)等の軽量手法、または最小 ONNX フィクスチャ。
- 実モデルは差し替え可能な設計(モデル/手法を選べる enum)にし、実装は将来へ引き継ぎ。ort を使う場合は 0027 の EP 基盤を再利用。
- 必要なら web 調査可(STFT/ISTFT ライブラリ、ort API)。`unsafe` を書かない。

## 2. 不変制約

- 変更範囲: float-ml / apps/ml-worker / Cargo.lock のみ。
- workspace lint 尊重、`unsafe` なし、`cargo fmt`/`clippy -D warnings` 通過。
- 非RT・非同期。0027 の supervisor / lifecycle / degrade を壊さない(既存テスト回帰維持)。
- 分離/除去の出力は非決定領域として扱い、golden/bit-exact 契約にしない。

## 3. 成果物

- ml-worker の denoise / separation ジョブ、float-ml 側 IPC 型・supervisor 経路。
- テスト: denoise 往復 / separation 往復(stem 数) / 決定的手法なら決定性 / worker 不在 degrade / 0026-0027 lifecycle 回帰維持。合成信号(サイン波 + ノイズ、L/R パン素材)で検証。
- 報告書 `docs/reports/0033_phase4_source_separation_denoise.md`(ステータス・受け入れマトリクス・テスト名・検証結果・未達正直列挙・実モデル統合の引き継ぎ)。

## 4. 受け入れ条件(テスト名付き実証)

1. denoise ジョブが IPC 往復し、処理後オーディオを返す。
2. separation ジョブが IPC 往復し、複数ステムを返す。
3. worker 不在/クラッシュで host が壊れない(degrade)。
4. 0026-0027 の既存テストが回帰しない。
5. RT 聖域不変(float-ml は engine 非依存のまま、出力は worker 内)。
6. 変更が float-ml/apps/ml-worker/Cargo.lock に限定(`git status`)。
7. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。採用した軽量手法の明記。未達・既知の限界(実モデル未統合、分離品質は経路実証レベル)。将来引き継ぎ(実モデル統合・製品 API 露出)。

作業完了後コミットしないこと。報告書必須。
