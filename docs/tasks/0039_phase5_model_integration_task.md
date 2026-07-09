# タスク0039: Phase 5 訓練モデル → propose/refine 統合(§9.3 退路の昇格)

担当: **Antigravity(ドラフト)→ Codex/Claude 検証**。設計書 §9.3 退路b(系統A合成データで audio-to-parameter モデルを訓練。データ工場が既にあるため着手障壁は低い)/ §2.4 境界規律。前提: 0027 ml-worker ort セッション基盤(`apps/ml-worker` / `crates/float-ml`)、0036 の audio-to-parameter ONNX(入力 `audio_features` / 出力 `fx_parameters` 固定2Dテンソル、`training/` の contract 参照)、0024/0029 の `propose_fx_chain` / `get_fx_proposal_context`。

## 0. スコープと境界(厳守)

0036 で訓練した audio-to-parameter モデルを **ml-worker の推論として載せ**、Fx 提案(`propose_fx_chain`)経路の候補生成に接続する(§9.3 退路の昇格)。変更してよい crate: `apps/ml-worker`(param 推論ジョブ)、`crates/float-ml`(IPC 型・supervisor メソッド)、`crates/float-tools`(propose 経路への接続)。**`crates/float-engine` RT・`crates/float-persist`・`crates/float-datafactory`・desktop の大改変はしない**(desktop は最小の表示があれば可)。

**核:**
1. **ml-worker param 推論ジョブ**: 0027 の ort セッション基盤を再利用し、audio-to-parameter ONNX(`audio_features`→`fx_parameters`)をロードして、入力実測特徴(AnalysisSummary 相当のベクトル)→ Fx パラメータを返す IPC ジョブを追加。モデルパス/ID は設定で受ける(0036 の contract に従う)。
2. **propose への接続**: `float-tools` の Fx 提案経路で、モデル出力を**候補(candidate)**として扱い、既存の実測グラウンディング(`get_fx_proposal_context`)+ `propose_fx_chain`(ProposeOnly draft・compare_preview 数値 delta)の枠組みに載せる。モデルは「候補・方向の仮説」であり、**採用は従来どおり ProposeOnly + ユーザー選択 + 実測検証**を通す(§2.4/§9.3)。
3. **degrade**: モデル/worker 不在時は従来の propose 経路(実測グラウンディングのみ)で成立。モデルは「あれば強化」。

## 1. 不変制約(厳守)

- 変更範囲: apps/ml-worker / float-ml / float-tools(+desktop 最小)。float-engine RT・persist・datafactory 非改変。
- **§2.4 境界規律**: モデル出力・埋め込み座標を説明に直接出さない。説明は実測層 + StructuredDiff。モデル出力は候補パラメータとして propose に入れ、実測 delta で提示。
- モデル出力の採用は ProposeOnly + 実測検証を必ず経由(モデルが権限昇格しない)。注入境界維持。
- 非RT・非同期・キャッシュ前提。RT/golden 経路にモデル出力を混入させない(非決定領域)。
- `unsafe` を書かない(ort は依存内)。**workspace lint 厳守: `cargo clippy --workspace --all-targets -- -D warnings` を必ず通す**(`cloned_ref_to_slice_refs` / `approx_constant` / 未使用変数などを残さない)。`cargo fmt --all --check` を通す。
- 検証は `TMPDIR=/private/tmp` を付けて `cargo build/test/clippy/fmt --workspace`。desktop を触ったら npm test/tsc/build。

## 2. 成果物

- ml-worker param 推論ジョブ + float-ml IPC + float-tools propose 接続。
- テスト: param 推論 IPC 往復(0036 contract 準拠の fixture/小モデル)/ propose がモデル候補を ProposeOnly draft 化し実測 delta を返す / degrade(モデル/worker 不在)/ 注入境界 / §2.4 境界(座標非露出)。
- 報告書 `docs/reports/0039_phase5_model_integration.md`(ステータス・受け入れマトリクス・テスト名・検証結果・§2.4/§9.3 境界維持・未達正直列挙・引き継ぎ)。

## 3. 受け入れ条件(テスト名付き)

1. ml-worker が audio-to-parameter モデルをロードし param 推論 IPC が往復。
2. propose 経路がモデル候補を ProposeOnly draft 化し compare_preview 数値 delta を返す。
3. モデル/worker 不在で従来 propose に degrade。
4. §2.4 境界(座標非露出)・注入境界・ProposeOnly 昇格なし。
5. `cargo build/test/clippy/fmt --workspace` PASS。engine/persist/datafactory 非改変(`git status`)。allocation-gated 違反0維持。

## 4. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。§2.4/§9.3 の境界維持。未達(実モデル品質は将来)。引き継ぎ。作業完了後コミットしないこと。報告書必須。web 調査可。**clippy/fmt を必ず通してから完了とすること。**
