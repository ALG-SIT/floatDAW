# タスク0030: Phase 4 VST3 実用化ハードニング + エディタ GUI(best-effort)

担当: **Codex**。設計書 v3 §9.3 / §「VST3 は Phase 3 で scan/instantiate/state 実験 → Phase 4 で実用化」/ §9.1「VST3 実用化の残(GUI 埋め込み等)」。前提: 既存 `crates/float-vst3`(audio component + state、build.rs で SDK バインド)、`crates/float-plugin-sandbox`(子プロセス隔離・RT ブリッジ)。

## 0. スコープと境界(厳守)

VST3 を「実用に足る」水準へ引き上げる。変更してよい crate: `crates/float-vst3` / `crates/float-plugin-sandbox` / `crates/float-plugin` / `apps/desktop`。**`crates/float-engine`(RT callback / graph)・`crates/float-ml` / `apps/ml-worker` / `crates/float-tools` の意味層には触れない**(別エージェントが engine を並行で触る。float-engine を変更しないこと)。

**核(必達 = これが未達なら失敗):VST3 実用化ハードニング(GUI 以外)**
1. **パラメータ実用化**: VST3 パラメータの列挙(id/name/range/normalized↔plain/step)を安定化し、desktop の**汎用パラメータ編集 UI**(スライダ/数値)から set/get できる(既存の parameter enumeration/health 経路と整合)。
2. **preset/state 実用化**: component state の save/load を content-addressed blob として往復(既存 state API を活用)。プリセット(.vstpreset もしくは内部 blob)ラウンドトリップ。
3. **scan/robustness**: scan cache(descriptor + mtime/hash 差分)、instantiate 失敗の構造化エラー、クラッシュ時ブラックリスト提案の経路が VST3 で通ること(既存 sandbox robustness と整合)。

**best-effort(partial 許容・正直に status):エディタ GUI 埋め込み**
4. VST3 `IPlugView` エディタのライフサイクル(create/attach/getSize/onSize/removed/close)の host 側プランビングと、desktop シェルが提供するネイティブ子ウィンドウ/ビューハンドルの受け渡し配線。**プラグインは sandbox 子プロセスで動くため、クロスプロセスでのネイティブビュー合成は極めて難しい**。完全合成が本タスクで達成できない場合は、達成できた範囲(ハンドル配線 / サイズ交渉 / ライフサイクル API)を実装し、**残りを報告書に「未達・研究課題」として正直に明記**すること。GUI 未達は核(1〜3)の達成を妨げない。

## 1. 不変制約

- 変更範囲: float-vst3 / float-plugin-sandbox / float-plugin / apps/desktop のみ。**float-engine の RT callback / graph を変更しない**。float-ml/ml-worker/float-tools 意味層に触れない。
- RT 聖域: 外部 VST3 コードは子プロセスでのみ実行。GUI/パラメータ/state 操作は非RT。RT callback に alloc/lock を持ち込まない。既存 allocation-gated テストを壊さない(engine 非変更なので自動的に維持されるはず。確認する)。
- `unsafe` は VST3 FFI 境界に限定し、workspace lint 方針に沿って float-ffi/float-vst3 の既存パターンに合わせる(新規 crate で無闇に unsafe を増やさない)。
- desktop: `npm test` / `npx tsc -b` / `npm run build` を通す。

## 2. 成果物

- 上記実装。テスト: パラメータ列挙/設定往復 / preset state roundtrip / scan robustness(VST3)/ エディタライフサイクル(達成範囲)。desktop UI テスト。
- 報告書 `docs/reports/0030_phase4_vst3_practical_gui.md`(ステータス: 核1〜3の達成 + GUI(4)の達成範囲と未達の正直明記・受け入れマトリクス・テスト名・検証結果・引き継ぎ)。
- 必要なら ADR(VST3 エディタのクロスプロセス方針 / preset フォーマット)。

## 3. 受け入れ条件(テスト名付き)

1. VST3 パラメータ列挙 + set/get 往復(desktop 汎用 UI から)。
2. VST3 component state / preset roundtrip(content-addressed）。
3. VST3 scan cache / instantiate 失敗構造化エラー / ブラックリスト提案経路。
4. (best-effort)エディタライフサイクル API とハンドル配線の達成範囲を実証。未達部分を明記。
5. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。desktop `npm test`/`tsc -b`/`build` PASS。
6. float-engine RT / float-ml / float-tools 意味層 未変更(`git status`)。allocation-gated 違反0維持。

## 4. 報告書書式

冒頭ステータス(核1〜3=達成想定 / GUI=部分達成の別記)。受け入れマトリクス。追加/変更ファイル。GUI クロスプロセス埋め込みの到達点と残課題(研究課題として正直に)。引き継ぎ。

作業完了後コミットしないこと。報告書必須。web 調査可(VST3 SDK IPlugView / IEditController / .vstpreset 仕様等)。
