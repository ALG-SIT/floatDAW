# Float DAW Phase 5 実装まとめ

作成日: 2026-07-09
対象タスク: 0035〜0039(実装報告 `docs/reports/0035_*.md` 〜 `docs/reports/0039_*.md`)
位置づけ: Phase 5「データエンジン・自己訓練」の実装記録。設計書 `float_daw_ai_partner_interaction_design.md` §8（データエンジン）、§3.3（選好からの意図推定）、§9.1（研究的新規性）、§9.3（退路の昇格）に対応する。Floatが生成する二系統のデータ（系統Aの合成ペア、系統Bの実軌跡refine journal）を訓練データに変換し、audio-to-parameterモデルと意図ベクトル推定を組み合わせる基盤を実装した。

Phase 5では、下記のソフトウェア受け入れ条件を満たした。モデル品質の実運用水準化、実データ収集、共有先との接続は別課題として残った。

-----

## 1. 実装範囲

| # | 内容 | 主成果 | コミット |
|---|---|---|---|
| 0035 | 系統B（refine journal）を統一訓練データセットへ変換 | `float-datafactory`にversion付き`TrainingExample`を追加。系統Aの`SynthesisPair`と系統Bの`JournalRecord`（float-persistから読み込み）を共通形式へ変換。JSONLの書き出し・往復検証、決定性、`skipped_missing_analysis`指標を実装 | ebc13b6 |
| 0036 | audio-to-parameter訓練パイプラインからONNXを生成 | 既存Rustコードを変更せず、`training/`にPython実装を追加。系統AのJSONLを標準化し、線形回帰で`audio_features`から`fx_parameters`を推定するONNXを生成。seed固定と軽量依存を採用し、read→train→export→onnxruntime推論をsmoke/pytestで検証 | a546109 |
| 0037 | 意図ベクトル推定の拡張 | `float-tools`でpreference_logのAdopted/Rejected埋め込みを比較して意図ベクトルを推定。confidenceと寄与数を返し、`SetCreativeIntentVector`へ接続。workerがない場合の縮退と§2.4の境界を維持 | 951fdfa |
| 0038 | 特徴量共有の選択制御 | `float-persist`にExportPolicy/Granularity/Anonymization（blake3）を追加し、`float-datafactory`から特徴量を出力。既定は共有しない設定とし、最小粒度では生データを含めない | 4c982ee |
| 0039 | 訓練モデルをpropose/refineへ接続 | `ml-worker`のparam推論ジョブ（0027のortを再利用し、0036のONNXをロード）、`float-ml` IPC、`float-tools` propose接続を実装。モデル出力はProposeOnlyのdraft候補として扱い、実測差分とともに提示。縮退動作と境界を維持 | 00b57ae |

-----

## 2. 学習と候補作成の接続

- 0035では、合成ペア（系統A）と実軌跡（系統Bのrefine journal）を単一の`TrainingExample`スキーマへ変換した。refine journalを本人の創作アーカイブとして保ち、訓練データへの利用を二次利用として扱う設計を維持した。
- 0036から0039では、データセット、audio-to-parameterモデルの訓練、ONNX出力、ml-worker（0027のort/EP基盤）での推論、propose候補の生成を接続した。データ工場を使う自己訓練の仕組みを実装した。
- 0037では、preference_log（Adopted/Rejected/Refined/Abandoned）から埋め込みを比較して意図ベクトルを推定し、`CreativeIntent.vector`へ格納した。
- §2.4と§9.3の境界を維持した。モデル出力や埋め込み座標を説明に出さず、モデルの出力を候補として扱う。採用にはProposeOnly、利用者の選択、実測検証を要し、モデル出力から権限を変更しない。注入境界も維持した。
- 0038では、共有を明示的な選択制とし、初期状態では共有しない。最小粒度では生音声と生プロジェクトを除き、識別子を匿名化できるようにした。創作アーカイブを本人が保持し、共有データはその二次利用とする設計を実装した。
- モデルやworkerが利用できない場合は、従来の実測値に基づくproposeと意味層を使わない機能へ縮退する。編集、プレビュー、RT処理は意味層に依存しない。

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

## 4. 検証結果（対象コミット: `00b57ae`）

| 区分 | 結果 |
|---|---|
| workspace | `cargo test --workspace` 成功（60スイート）/ `cargo clippy --workspace --all-targets -- -D warnings` 成功 / `cargo fmt --all --check` 成功 |
| データ統一(0035) | `float-datafactory` 8 テスト(系統A/B→TrainingExample、統一 JSONL roundtrip、決定性) |
| 訓練(0036) | `training/`のvenvでsmokeを2回実行し、決定的で有限な予測を確認。pytest 1件でread→train→ONNX→onnxruntime推論を検証 |
| 意図推定(0037) | `test_intent_vector_estimation_from_preference_log_deterministic` / `..._degrades_when_worker_absent` / `..._injection_boundary` / `..._boundary_rule_coordinates_isolated` / `..._connects_to_set_creative_intent_vector` |
| 共有(0038) | `test_opt_in_local_first_gate` / `test_sharing_granularity_differences` / `test_versioned_shared_bundle_roundtrip_and_determinism` / `test_anonymization_modes` |
| モデル統合(0039) | `param_inference_job_round_trips_over_ipc` / `propose_fx_chain_applies_model_candidate_and_degrades_when_missing` / `offline_jobs_degrade_when_worker_is_unavailable` |
| RT/境界 | float-engine RT 未変更 → allocation-gated 違反0維持。§2.4 境界(座標非露出)・ProposeOnly 昇格なし・注入境界維持 |

-----

## 5. 当時の残課題・既知の限界(Phase 5 と独立、または将来)

| 項目 | 内容 | 当時の状況 |
|---|---|---|
| モデル品質 | audio-to-parameter は経路実証(線形回帰・小データ)。実運用水準には実データ量・アーキテクチャ改善が必要 | 将来(実データ蓄積後) |
| 意図推定の弁別能 | 実 CLAP 埋め込みモデル未統合のため方向推定は限定的(Phase 4 引き継ぎ) | 実モデル統合後 |
| 実データ収集 | 系統B は本人の実運用 refine journal が育って初めて量が出る。系統A は権利クリア実コーパス投入が将来 | 実運用/将来 |
| 共有チャネル・UI | opt-in 共有はスキーマ・ゲート・匿名化まで。実際の共有先(寄付先)・UI は未 | 将来(§8.3) |
| refine モデル訓練 | 深化 0041 で実装済(系統B軌跡から refine 調整モデル → ml-worker 推論 → refine_draft 候補、routing 検証必須)。品質の実運用水準化は将来 | 0041 で達成 / 品質は将来 |
| 実機・手動確認 | Phase 3の64トラック実機サインオフ、desktopの手動確認 | 実機測定・手動操作が必要 |

-----

## 6. 追加実装（0040〜0041）

Phase 5本体に続き、関連する2タスクを実装した。

| # | 内容 | 主成果 | コミット |
|---|---|---|---|
| 0040 | 評価指標（§7のパートナー検証メトリクス） | `float-tools/metrics.rs`でrefine journalから収束長・routingの分布、言い直し頻度、選好率を算出する`PartnerMetrics`と、Tool APIの`get_partner_metrics`を追加。目標値は定めず、指標の算出経路を実装。journalが空の場合は縮退 | 0fdd7bc |
| 0041 | refineモデル訓練（§9.3の退路を昇格） | `training/refine_*.py`で系統Bの軌跡と系統Aの補完データからrefine調整モデルを訓練し、ONNXを生成。smoke/pytest、ml-workerのrefine推論ジョブ、`refine_draft(use_model)`の候補接続を追加。モデル候補も`validate_refine_routing`を通し、routingを迂回させない。AdjustのRoutingViolationを維持し、ProposeOnlyを昇格させない。モデル、worker、音声がない場合は縮退 | 2e3db1f |

これにより §9.3 退路は audio-to-parameter(0036/0039)に加え refine 調整(0041)まで昇格し、パートナー性の評価指標(§7)も journal から算出可能になった。

### refineの検証条件

degradeで消費した親Draftを成功ケースで再利用しない。音声のないプロジェクトでは`render_current`が空の差分を返すため、空の差分でも`RoutingViolation`を回避できないことを検証する。
