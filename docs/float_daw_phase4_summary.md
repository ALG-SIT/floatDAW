# Float DAW Phase 4 実装まとめ

作成日: 2026-07-09
対象タスク: 0026〜0034(実装報告 `docs/reports/0026_*.md` 〜 `docs/reports/0034_*.md`)
位置づけ: Phase 4「拡張」— 意味層(埋め込み)/ VST3 実用化 / AU / MIDI・ピアノロール / ソース分離・ノイズ除去 / deadline-aware worker pool / データ工場 — のソフトウェア完了記録。設計書 v3 §13 Phase 4 スコープ、および第二設計書 `float_daw_ai_partner_interaction_design.md` §2.3/§5/§8/§9.1 に対する実装結果・設計判断・暫定措置を一箇所に固定する。

ステータス: **Phase 4 ソフトウェア完了**(下記スコープ項目のソフト受け入れ条件が全て閉じた。実機サインオフ・実 CLAP モデル統合・VST3 クロスプロセス GUI 合成・実権利クリアコーパス投入は Phase 4 と独立に残る/研究課題として明記)。

-----

## 1. タスク経緯と担当

| # | 内容 | 担当 | 主成果 | コミット |
|---|---|---|---|---|
| 0026 | ml-worker 骨格 + 隔離プロセス管理 | Codex | `crates/float-ml`(非RT supervisor: 遅延起動/heartbeat/SIGTERM→kill/クラッシュ検出/backoff 再起動→恒久不在縮退)+ `apps/ml-worker`(stdio IPC 骨格)。length-prefix JSON IPC | 2bae5cb |
| 0027 | 埋め込み推論 + EP フォールバック + キャッシュ | Codex | `apps/ml-worker` に ort 2.0.0-rc.12、実行時 EP 検出(CoreML→CPU)、EmbeddingJob 推論、fixture ONNX。`float-ml` に content-addressed 埋め込みキャッシュ(`blake3(proxy_hash+model_id+model_version+ep_id)`) | 5093f9e |
| 0028 | 系統A データ工場(オフライン合成ペア) | Antigravity | `crates/float-datafactory` + `apps/data-factory`。決定的 Command batch サンプラ × 非RT render × float-dsp 解析でペア量産、versioned JSONL スキーマ。既存 crate 非改変 | 29b2b89 |
| 0029 | 意味層の用途接続(製品面) | Codex | `AnalysisKind::Embedding`(ml-worker ルーティング)、`float-tools` の類似検索/提案分散/意図ベクトル推定、`SetCreativeIntentVector`、desktop 最小 UI、schema v2→v3。§2.4 境界規律維持 | 020d946 |
| 0033 | ソース分離 / ノイズ除去(オフライン) | Codex | ml-worker に denoise(スペクトルゲーティング系)/ source separation(軽量スペクトル/中央定位)ジョブ。手法選択 enum。非RT・degrade 維持 | 39f0e2f |
| 0034 | deadline-aware worker pool | Codex | `float-engine` に静的トラック並列レンダ(preallocated scratch / seqlock / deadline miss→前回バッファ fallback + xrun カウンタ)。逐次と bit-exact | 841cc33 |
| 0030 | VST3 実用化ハードニング + エディタ GUI(best-effort) | Antigravity → Codex 仕上げ | パラメータ列挙+汎用 UI、state/preset roundtrip、scan robustness。IPlugView ライフサイクル配線(GUI クロスプロセス合成は研究課題として部分達成) | fcb82af |
| 0032 | MIDI + ピアノロール | Antigravity(空振り)→ Codex | `float-core` MIDI モデル+note Command(add/delete/move/resize/velocity)、`float-engine` 決定的内蔵シンセ(bit-exact)、`float-tools` schema v3→v4、desktop ピアノロール UI | 3a1fb0d |
| 0031 | AU(Audio Unit)バックエンド(macOS) | Codex | `crates/float-au`(AUv2 発見/instantiate/render/param 列挙)、`BackendKind::Au` 統合、sandbox 子プロセス AU 実行 | e9dea3b |

Phase 3.5 封(0025 closeout)は本 Phase 4 の直前に単独コミット(7ef1b85)。

-----

## 2. スコープ達成状況(設計書 Phase 4 対応)

| 設計書 Phase 4 項目 | 状態 | 実装 |
|---|---|---|
| 意味層稼働(ml-worker / EP フォールバック / 埋め込みキャッシュ) | 達成 | 0026 骨格 + 0027 推論・EP・キャッシュ |
| `AnalysisKind::Embedding` + 意味層の用途(類似/分散/意図推定) | 達成 | 0029 |
| VST3 実用化(パラメータ/state/preset/scan)+ GUI 埋め込み | 達成(GUI は部分達成・研究課題) | 0030 |
| AU(macOS) | 達成 | 0031 |
| MIDI・ピアノロール | 達成 | 0032 |
| ソース分離・ノイズ除去 | 達成(軽量手法で経路実証、実モデルは将来) | 0033 |
| deadline-aware worker pool | 達成 | 0034 |
| 系統A データ工場ジョブ | 達成(合成信号で実証、実コーパスは将来) | 0028 |
| plugin sandbox プロセス | 既達成(Phase 4 前段 0016〜0023) | — |

-----

## 3. 中心命題の検証結果

- **意味層は「あれば強化、なくても成立」の位置に置かれた**: `float-tools` は optional な `MlWorkerSupervisor` を保持し、worker 不在時は semantic 結果を空で返す。既存の編集・プレビュー・RT 経路は意味層なしで成立する(§2.3 の設計方針を機構で担保)。
- **説明可能性の境界規律(§2.4)を維持**: 埋め込み座標は説明/提案カードに一切出さない。類似は selector+distance、分散は nearest distance + StructuredDiff、意図推定は blob ref + confidence のみ。説明は従来どおり実測層 + StructuredDiff。
- **RT 聖域は不変**: 外部プラグイン(VST3/AU)は子プロセスのみ。ml-worker・埋め込み・ソース分離は全て非RT・非同期・キャッシュ前提で、出力が RT/レンダ/golden 経路へ混入しない。deadline-aware worker pool は preallocated + seqlock + deadline fallback で allocation-gated 違反0を維持し、並列出力は逐次と bit-exact。MIDI 内蔵シンセも callback allocation-free かつ bit-exact。
- **AI/人間同型 Command 規律を MIDI にも拡張**: MIDI note Command が CommandBus 5段・undo・StructuredDiff・注入境界・published schema(v4)を満たす。
- **非決定性の規律(§5.3)**: 埋め込み/分離出力は非決定領域として明示し、golden/bit-exact 契約から分離。オーディオ処理の決定性(内蔵シンセ・worker pool)とは別世界として境界を引いた。

-----

## 4. 新規クレート / アプリ

```text
crates/float-ml         非RT ml-worker supervisor(遅延起動/IPC/EP capability/埋め込みキャッシュ)
crates/float-datafactory 系統A 合成ペア生成(サンプラ/pipeline/persistence)
crates/float-au         AUv2 バックエンド(発見/instantiate/render/param)
apps/ml-worker          ONNX Runtime worker(EP フォールバック/埋め込み/denoise/separation)
apps/data-factory       データ工場 CLI
```

既存改変: `float-dsp`(AnalysisKind::Embedding)、`float-core`(SetCreativeIntentVector / MIDI モデル+Command)、`float-tools`(意味層 API・MIDI schema・COMMAND_SCHEMA_VERSION →4)、`float-engine`(worker pool・MIDI note 配線+内蔵シンセ)、`float-vst3`/`float-plugin`/`float-plugin-sandbox`(VST3 実用化+editor 配線・AU backend)、`apps/desktop`(意味層 UI・VST3 param UI・ピアノロール)。

-----

## 5. 検証ステータス(main HEAD = e9dea3b)

| 区分 | 結果 |
|---|---|
| workspace | `cargo test --workspace` PASS(60 スイート)/ `cargo clippy --workspace --all-targets -- -D warnings` PASS / `cargo fmt --all --check` PASS |
| RT allocation-gated | 違反0。既存群 + `worker_pool_callback_path_is_allocation_free` / `worker_pool_graph_swap_stress_remains_allocation_free_on_rt_thread` / `midi_note_synth_callback_path_is_allocation_free` |
| 決定性 | `worker_pool_parallel_render_is_bit_exact_with_sequential_for_1_to_n_workers` / `midi_builtin_synth_is_bit_exact` |
| 意味層境界・注入 | `semantic_paths_keep_injection_text_as_data_and_cannot_elevate_policy` / `analysis_kind_embedding_degrades_without_worker` ほか |
| desktop | `npm test`(11)/ `npx tsc -b` / `npm run build` PASS |
| プラグイン | VST3: パラメータ/state/preset/scan(実 SDK ビルド)。AU: 実システム AU で発見+instantiate+render |

**注: レビューで実 SDK 限定の統合バグを修正** — 0030 で bridge.cpp のヘッダパス(`base/`→`gui/iplugview.h`)と `createView` シグネチャ誤りが、worktree の SDK 無しスタブビルドに隠れていたため、main の実 SDK ビルドで顕在化させ修正した(コミット fcb82af に含む)。**教訓: git worktree はサブモジュールを populate しないため、submodule 依存 crate はワークツリーでスタブビルドされ統合バグを隠す。最終検証は必ずサブモジュールのある main で行う。**

-----

## 6. 開発運用メモ(自律開発)

- Claude(Cowork)が desktop-commander 経由で Mac 上の `codex exec` / `agy --print` を直接起動し、日本語タスク指示書を渡して実装 → Claude が独立に build/test/clippy/fmt を再検証 → 単独コミット、という自律ループで実施。
- 並列化は git worktree で作業ツリーを分離し、crate 領域が重ならないタスク対を同時実行(0027‖0028、0029‖0033、0030‖0034、0031‖0032)。マージ時に Claude が Cargo.lock を再生成し検証。
- **git provenance**: タスクごとに単独コミット(§Phase3.5 §7 の運用ルールを徹底)。
- **エージェント特性の実地確認**: Codex は本環境で安定。Antigravity(`agy --print`)は 0028 で成功したが 0030/0032 で空出力・無/部分成果となり信頼性が不安定 → 該当分は Codex で仕上げ/再実装した(「Gemini で量、GPT で詰める」の詰め側を厚めに運用)。Codex は一度 usage 上限に当たったがリセット後に継続。

-----

## 7. 残課題・既知の限界(Phase 4 と独立、または将来)

| 項目 | 内容 | 位置づけ |
|---|---|---|
| 実 CLAP 音声埋め込みモデル | 現状は fixture ONNX で推論経路のみ実証。意味層の弁別能は限定的 | モデル調達・配布ポリシー(model id/version × proxy hash × cache key 互換)を将来固定 |
| VST3 エディタ GUI クロスプロセス合成 | IPlugView ライフサイクル/ハンドル配線まで。子プロセスのネイティブビュー合成は未達 | 研究課題 |
| AU | AUv2 effect 中心。AUv3(app-extension)/ GUI は対象外 | 将来 |
| ソース分離/ノイズ除去 | 軽量 DSP で経路実証。実モデル(Demucs 等)未統合 | 将来(0027 EP 基盤に載せる) |
| データ工場 | 合成信号で実証。実権利クリアコーパス未投入、系統B(実軌跡 refine journal)連携未 | 将来(§8) |
| ローカル LLM | AI パートナーは外部 LLM + LLM2Fx 作法(Phase 3.5)。ローカル LLM 常駐は未着手 | On the horizon(NPU/GPU オフロード方針と併せ将来) |
| 実機サインオフ | 64 トラック実機(Mac Studio)長時間・callback 最悪時間・xrun 率・保存→強制終了→復旧成功率。worker pool の性能値は NullBackend では不可、実機に委ねる | Phase 3 由来と併せ maluyuu 手動 |
| desktop 手動確認 | 意味層 UI / VST3 param UI / ピアノロール / VST3・AU の実操作(`tauri dev` or 署名ビルド) | maluyuu 手動 |

-----

## 8. 判定

Phase 4 のソフトウェア側スコープ(0026〜0034)は全て実装・検証・単独コミット済みで、workspace 全緑・RT allocation-gated 違反0・意味層境界規律維持を満たす。上表の残課題は「実機/実モデル/研究課題/手動確認」であり、いずれも Phase 4 ソフト完了をブロックしない。Phase 4 は本まとめの受け入れ状況に基づき、ソフトウェア完了扱いで切れる状態。
