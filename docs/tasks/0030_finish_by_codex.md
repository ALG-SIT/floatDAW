# タスク0030 仕上げ(Codex): VST3 実用化ハードニング + エディタ GUI(best-effort)を完成させる

このワークツリー(作業 root)には **前段エージェント(Antigravity)が入れた未コミット変更**が既にある(`crates/float-vst3`・`crates/float-plugin`・`crates/float-plugin-sandbox` に約850行、VST3 パラメータ列挙・state・editor(IPlugView)配線の土台)。これを**破棄せず土台として活かし**、タスク0030 を完成水準へ詰める。元要件は `docs/tasks/0030_phase4_vst3_practical_gui_task.md`。

## やること

1. **既存変更のレビューと整合**: 既存の float-vst3/plugin/sandbox 変更を読み、API 整合・命名・エラー型を既存規約に合わせる。`dead_code` 等の warning を解消(`clippy --workspace --all-targets -- -D warnings` を通す)。
2. **核(必達)1〜3 の完成**:
   - VST3 パラメータ列挙(id/name/range/normalized↔plain/step)+ set/get 往復を安定化し、**`apps/desktop` に汎用パラメータ編集 UI**(スライダ/数値)を追加して set/get を配線。
   - component state / preset の save/load を content-addressed で往復(既存 state API 活用)。desktop から扱えること。
   - scan cache / instantiate 失敗の構造化エラー / クラッシュ時ブラックリスト提案の VST3 経路を確認・補完。
3. **best-effort(4)エディタ GUI**: 既存 IPlugView 配線を活かし、ライフサイクル(create/attach/getSize/onSize/removed/close)とネイティブハンドル受け渡しの到達点を固める。sandbox 子プロセスのクロスプロセス合成は極めて難しいので、**達成範囲を実装し、未達は報告書に研究課題として正直に明記**。
4. **テスト**: パラメータ列挙/set-get 往復・state/preset roundtrip・scan robustness・editor ライフサイクル(達成範囲)。desktop の `npm test` を追加/更新。
5. **報告書** `docs/reports/0030_phase4_vst3_practical_gui.md`(ステータス: 核1〜3=達成 / GUI=部分達成を別記。受け入れマトリクス・テスト名・検証結果・未達正直列挙・引き継ぎ)。

## 不変制約(厳守)

- 変更範囲: `crates/float-vst3` / `crates/float-plugin` / `crates/float-plugin-sandbox` / `apps/desktop` のみ。**`crates/float-engine`(RT callback/graph)・`crates/float-ml`・`apps/ml-worker`・`crates/float-tools` 意味層に触れない**。
- RT 聖域: 外部 VST3 は子プロセスのみ。GUI/param/state は非RT。allocation-gated を壊さない。
- `unsafe` は VST3 FFI 境界に限定し既存パターンに合わせる。
- 検証: `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。`cd apps/desktop && npm test && npx tsc -b && npm run build` PASS。

## 受け入れ条件

元タスク §3 に同じ。完了後コミットしないこと。報告書必須。web 調査可。
