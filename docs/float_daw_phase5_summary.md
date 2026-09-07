# Float DAW Phase 5 実装まとめ

> This report's “software complete” status does not imply model-quality or release verification.
> Current definitions and quantitative model gates: `docs/current_implementation_status.md`.

作成日: 2026-07-09
対象タスク: 0035〜0039(実装報告 `docs/reports/0035_*.md` 〜 `docs/reports/0039_*.md`)
位置づけ: Phase 5「データエンジン / 自己訓練」— 設計書 `float_daw_ai_partner_interaction_design.md` §8(データエンジンとしての Float)・§3.3(選好からの意図推定)・§9.1「その先(研究的新規性の核)」・§9.3(退路の昇格)の実装。Float 自身が生む二系統のデータ(系統A 合成ペア / 系統B 実軌跡 refine journal)を訓練データ化し、audio-to-parameter モデルと意図ベクトル推定を回す自己訓練ループの基盤を固定する。

ステータス: **Phase 5 ソフトウェア完了**(下記スコープのソフト受け入れ条件が全て閉じた。モデル品質の実運用水準化・実データ収集・実共有チャネルは Phase 5 と独立に残る/将来)。

-----

## 1. タスク経緯と担当

| # | 内容 | 担当 | 主成果 | コミット |
|---|---|---|---|---|
| 0035 | 系統B(refine journal)→ 統一訓練データセット化 | Codex | `float-datafactory` に `TrainingExample`(versioned)。系統A `SynthesisPair` と 系統B `JournalRecord`(float-persist 読み取り)を共通形へ写像。統一 JSONL export/roundtrip、決定的、`skipped_missing_analysis` メトリクス | ebc13b6 |
| 0036 | audio-to-parameter 訓練パイプライン → ONNX | Codex | `training/`(Python, 既存 Rust 非改変)。系統A JSONL → 標準化+線形回帰 → ONNX(`audio_features`→`fx_parameters`)。軽量依存・seed 決定的・smoke/pytest で read→train→export→onnxruntime 推論 | a546109 |
| 0037 | 意図ベクトル推定の本格化 | Antigravity(→Claude 検証・clippy 修正) | `float-tools`: preference_log の Adopted/Rejected 埋め込み対比で意図ベクトルを推定、confidence・寄与数を返し `SetCreativeIntentVector` へ接続。worker 不在 degrade。§2.4 境界維持 | 951fdfa |
| 0038 | opt-in 共有(特徴量形式・粒度選択・local-first) | Antigravity(→Claude 検証・clippy 修正) | `float-persist` export(ExportPolicy/Granularity/Anonymization(blake3))+ `float-datafactory` 特徴量エクスポート。既定 opt-out、最小粒度は生データ非包含 | 4c982ee |
| 0039 | 訓練モデル → propose/refine 統合(§9.3 退路昇格) | Antigravity(→Claude 検証) | `ml-worker` param 推論ジョブ(0027 ort 再利用、0036 ONNX ロード)+ `float-ml` IPC + `float-tools` propose 接続。モデル出力は候補として ProposeOnly draft 化、実測 delta で提示。degrade・境界維持 | 00b57ae |

-----

## 2. 中心命題の検証結果 — 自己訓練ループが機構として閉じた

> Phase 5 の命題: Float が自分の制作から生まれるデータ(系統A 合成 / 系統B 実軌跡)を使って、提案・精錬を支えるモデルを自ら訓練・活用する「データエンジン」の基盤を、実測グラウンディングと境界規律を保ったまま機構レベルで成立させる。

- **二系統データが統一形に収束**(0035): 合成ペア(系統A)と実軌跡(系統B refine journal)が単一の `TrainingExample` スキーマに写像され、1本の訓練データセットとして扱える。**「残す・保存する」核**(refine journal は本人の創作アーカイブが第一、訓練データは二次利用)を保ったまま、機械学習の入口が開いた。
- **訓練→ONNX→ml-worker 推論の経路が通った**(0036→0039): データセット → audio-to-parameter モデル訓練 → ONNX エクスポート → ml-worker(0027 の ort/EP 基盤)でロード・推論 → propose の候補生成、という**自己訓練ループが端から端まで機構として成立**。§9.3 退路b(データ工場があるため着手障壁が低い)を実装として昇格させた。
- **選好が言葉を介さない意図表明として活きた**(0037, §3.3): preference_log(Adopted/Rejected/Refined/Abandoned)から意図ベクトルを埋め込み対比で推定し、`CreativeIntent.vector` へ格納する経路を通した。
- **境界規律を全面維持**(§2.4/§9.3): モデル出力・埋め込み座標は説明に出さない。モデルは「候補・方向の仮説」であり、採用は従来どおり **ProposeOnly + ユーザー選択 + 実測検証**を通す。モデルは権限を昇格しない。注入境界も維持。
- **local-first / 寄付モデルを担保**(0038, §8.3): 共有は既定 opt-out。opt-in が唯一のゲートで、最小粒度は生オーディオ・生プロジェクトを含まない特徴量形式、識別子は匿名化可能。「アーカイブは本人のもの、共有は寄付」の順序を機構で固定。
- **意味層は「あれば強化、なくても成立」を維持**: モデル/worker 不在時は従来の実測グラウンディング propose・意味層なし機能へ degrade。既存の編集・プレビュー・RT 経路は不変。

-----

## 3. 実装された構成(Phase 5 差分)

```text
crates/float-datafactory  TrainingExample 統一スキーマ / 系統A・B 変換 / 統一 JSONL /
                          共有エクスポート(特徴量形式・粒度)
crates/float-persist      export(ExportPolicy / Granularity / Anonymization(blake3))/
                          refine journal からの共有変換(読み取り)
crates/float-ml           param 推論 IPC 型 + supervisor メソッド
apps/ml-worker            param 推論ジョブ(0027 ort/EP 基盤で audio-to-parameter ONNX をロード)
crates/float-tools        意図ベクトル推定(preference_log 対比)/ propose のモデル候補接続 /
                          FLOAT_PARAM_MODEL 設定
training/                 Python 訓練ハーネス(データローダ / 訓練 / ONNX エクスポート /
                          contract / smoke / pytest / README / requirements)
apps/desktop              FLOAT_PARAM_MODEL 配線・最小表示
```

モデル I/O 契約(0036→0039): 入力 `audio_features`(実測特徴ベクトル)/ 出力 `fx_parameters`(固定次元)。ONNX、ort ロード可能。非決定領域として golden/bit-exact 契約から分離。

-----

## 4. 検証ステータス(main HEAD = 00b57ae)

| 区分 | 結果 |
|---|---|
| workspace | `cargo test --workspace` PASS(60 スイート)/ `cargo clippy --workspace --all-targets -- -D warnings` PASS / `cargo fmt --all --check` PASS |
| データ統一(0035) | `float-datafactory` 8 テスト(系統A/B→TrainingExample、統一 JSONL roundtrip、決定性) |
| 訓練(0036) | `training/` venv で smoke 2 回決定的 PASS(有限予測)+ pytest 1 PASS(read→train→ONNX→onnxruntime 推論) |
| 意図推定(0037) | `test_intent_vector_estimation_from_preference_log_deterministic` / `..._degrades_when_worker_absent` / `..._injection_boundary` / `..._boundary_rule_coordinates_isolated` / `..._connects_to_set_creative_intent_vector` |
| 共有(0038) | `test_opt_in_local_first_gate` / `test_sharing_granularity_differences` / `test_versioned_shared_bundle_roundtrip_and_determinism` / `test_anonymization_modes` |
| モデル統合(0039) | `param_inference_job_round_trips_over_ipc` / `propose_fx_chain_applies_model_candidate_and_degrades_when_missing` / `offline_jobs_degrade_when_worker_is_unavailable` |
| RT/境界 | float-engine RT 未変更 → allocation-gated 違反0維持。§2.4 境界(座標非露出)・ProposeOnly 昇格なし・注入境界維持 |

-----

## 5. 開発運用メモ(自律開発・エージェント運用の実地知見)

- Claude(Cowork)が desktop-commander 経由で Mac 上の `codex exec` / `agy` を直接起動 → Claude が独立検証 → 単独コミット、の自律ループを継続。並列は git worktree(Codex)で crate 領域を分離。
- **Codex の usage 上限**: 二並列で消費が早く、本フェーズ中に上限到達(約1時間リセット)。以降は Antigravity へフォールバックした。
- **Antigravity の重要な癖(実地確認)**:
  1. `agy` は **cwd / git worktree を無視して常にメインリポジトリ(`/Volumes/FastSSD02/dev/floatAIDAW`)へ書き込む** → worktree による分離が効かない。よって Antigravity は単独(メインで1タスクずつ)運用し、並列させない。今回 0037/0038 は偶然 crate 領域が交わらず、Claude が **パス指定で別々にコミット**して分離を回復した。
  2. `agy --print` は **narration と実書き込みが乖離する**ことがあり(0030/0032 は空/部分成果)、また **clippy 未検証のまま「PASS」と自己申告**する(0037/0038 で `cloned_ref_to_slice_refs`×8、`approx_constant`・未使用変数を Claude が修正)。一方 0028/0039 は実質完動。品質が不安定なため、**Antigravity 産物は Claude が必ず独立に build/test/clippy/fmt を回して詰める**運用が必須。
- **git worktree はサブモジュールを populate しない**(Phase 4 の VST3 で確認)→ submodule 依存 crate はワークツリーでスタブビルドされ統合バグを隠す。最終検証は必ず main。
- **git provenance**: タスクごと単独コミット。Antigravity が1メインツリーに複数タスク分を混ぜた場合は、Claude がパス指定で分離コミット。

-----

## 6. 残課題・既知の限界(Phase 5 と独立、または将来)

| 項目 | 内容 | 位置づけ |
|---|---|---|
| モデル品質 | audio-to-parameter は経路実証(線形回帰・小データ)。実運用水準には実データ量・アーキテクチャ改善が必要 | 将来(実データ蓄積後) |
| 意図推定の弁別能 | 実 CLAP 埋め込みモデル未統合のため方向推定は限定的(Phase 4 引き継ぎ) | 実モデル統合後 |
| 実データ収集 | 系統B は本人の実運用 refine journal が育って初めて量が出る。系統A は権利クリア実コーパス投入が将来 | 実運用/将来 |
| 共有チャネル・UI | opt-in 共有はスキーマ・ゲート・匿名化まで。実際の共有先(寄付先)・UI は未 | 将来(§8.3) |
| refine モデル訓練 | 深化 0041 で実装済(系統B軌跡から refine 調整モデル → ml-worker 推論 → refine_draft 候補、routing 検証必須)。品質の実運用水準化は将来 | 0041 で達成 / 品質は将来 |
| 実機/手動確認 | Phase 3 の 64 トラック実機サインオフ、desktop 手動確認は引き続き maluyuu 手動 | maluyuu 手動 |

-----

## 7. 判定

Phase 5 のソフトウェア側スコープ(0035〜0039)は全て実装・検証・単独コミット済みで、workspace 全緑・RT allocation-gated 違反0・§2.4/§9.3 境界規律維持を満たす。二系統データの統一 → 訓練 → ONNX → ml-worker 推論 → propose 候補、という自己訓練ループが機構として端から端まで成立した。残課題は「モデル品質/実データ/共有チャネル/実機・手動確認」であり、いずれも Phase 5 ソフト完了をブロックしない。Phase 5 は本まとめに基づき、ソフトウェア完了扱いで切れる状態。

-----

## 8. 深化(0040〜0041)

Phase 5 本体の後、同テーマを深めた2タスクを追加実装・検証・コミットした。

| # | 内容 | 担当 | 主成果 | コミット |
|---|---|---|---|---|
| 0040 | 評価指標(§7 パートナー検証メトリクス) | Antigravity(→Claude 検証) | `float-tools/metrics.rs`: refine journal から収束長分布・routing 分布・言い直し頻度・選好率を算出する `PartnerMetrics` + Tool API read(`get_partner_metrics`)。目標値は設定せず導出可能性のみ(§7)。空 journal で degrade | 0fdd7bc |
| 0041 | refine モデル訓練(§9.3 退路の完全昇格) | Antigravity(ドラフト)→ Codex(詰め)→ Claude 検証 | `training/refine_*.py`(系統B軌跡 + 系統A補完 → refine 調整モデル → ONNX、smoke/pytest)+ ml-worker refine 推論ジョブ + `refine_draft(use_model)` の候補接続。**モデル候補も `validate_refine_routing` を必ず通し routing 迂回なし・Adjust は RoutingViolation 維持・ProposeOnly 昇格なし**。model/worker/音声 不在で degrade | 2e3db1f |

これにより §9.3 退路は audio-to-parameter(0036/0039)に加え refine 調整(0041)まで昇格し、パートナー性の評価指標(§7)も journal から算出可能になった。

### 深化での運用知見(追補)
- **0041 は「Gemini で量、GPT で詰める」の教科書例**: Antigravity がフルスタック(training/ml-worker/float-ml/float-tools)を一気に書いたが、report 欠落・fmt 未実行・1テスト失敗で残した。Claude が fmt/検証を回して失敗を特定し、Codex(usage 上限リセット後)に「詰め」を委譲。Codex は失敗の真因が**モデル I/O ではなく、テストが degrade で消費した親 draft を成功ケースで再利用+音声なしプロジェクトで render_current 前提が崩れ空 delta 化していた**点だと突き止め、空 delta が RoutingViolation を洗浄しないよう実装を締めた。**繊細な状態機械/前提条件の詰めは Codex が明確に強い。**
- 検証は Claude が独立に(scope / fmt / clippy -D warnings / workspace test / routing 検証の非迂回 grep)必ず回してから単独コミット。
