# Float DAW Phase 4 実装まとめ

作成日: 2026-07-09
対象タスク: 0026〜0034(実装報告 `docs/reports/0026_*.md` 〜 `docs/reports/0034_*.md`)
位置づけ: Phase 4「拡張」— 意味層（埋め込み）、VST3、AU、MIDI・ピアノロール、ソース分離・ノイズ除去、deadline-aware worker pool、データ工場のソフトウェア完了記録。設計書 v3 §13 Phase 4、および `float_daw_ai_partner_interaction_design.md` §2.3/§5/§8/§9.1 に対する実装結果・設計判断・暫定措置をまとめる。

Phase 4では、下記のソフトウェア受け入れ条件を満たした。実機サインオフ、実CLAPモデル統合、VST3のクロスプロセスGUI合成、権利処理済みコーパスの投入は別課題として残った。

-----

## 1. タスクと成果

| # | 内容 | 主成果 | コミット |
|---|---|---|---|---|
| 0026 | ml-worker の基盤とプロセス隔離 | `crates/float-ml`に非RT supervisor（遅延起動、heartbeat、SIGTERM後のkill、クラッシュ検出、backoff再起動、恒久不在時の縮退）を実装。`apps/ml-worker`にstdio IPC骨格を用意し、length-prefix JSON IPCを採用 | 2bae5cb |
| 0027 | 埋め込み推論、EPフォールバック、キャッシュ | `apps/ml-worker`にort 2.0.0-rc.12、実行時EP検出（CoreML→CPU）、EmbeddingJob推論、fixture ONNXを追加。`float-ml`にcontent-addressed埋め込みキャッシュを実装 | 5093f9e |
| 0028 | 系統Aデータ工場（オフライン合成ペア） | `crates/float-datafactory`と`apps/data-factory`を追加。決定的Command batchサンプラー、非RTレンダリング、float-dsp解析でペアを生成し、versioned JSONLスキーマに保存 | 29b2b89 |
| 0029 | 意味層の製品機能への接続 | `AnalysisKind::Embedding`によるml-workerルーティング、類似検索、提案の分散、意図ベクトル推定、`SetCreativeIntentVector`、desktop最小UIを実装。schemaをv2からv3へ更新 | 020d946 |
| 0033 | ソース分離・ノイズ除去（オフライン） | ml-workerにdenoise（スペクトルゲーティング系）とsource separation（軽量スペクトル・中央定位）のジョブを追加。非RT処理とworker不在時の縮退を維持 | 39f0e2f |
| 0034 | deadline-aware worker pool | `float-engine`に静的トラック並列レンダリングを実装。事前確保scratch、seqlock、deadline miss時の前回バッファfallback、xrunカウンターを備え、逐次処理とbit-exactを確認 | 841cc33 |
| 0030 | VST3の実用化とエディタGUI | パラメータ列挙、汎用UI、state/preset roundtrip、scan robustnessを実装。IPlugViewのライフサイクルを配線した。GUIのクロスプロセス合成は研究課題として残った | fcb82af |
| 0032 | MIDIとピアノロール | `float-core`にMIDIモデルとnote Command（add/delete/move/resize/velocity）、`float-engine`に決定的な内蔵シンセ、`float-tools`にschema v3→v4、desktopにピアノロールUIを追加 | 3a1fb0d |
| 0031 | AU（Audio Unit）バックエンド（macOS） | `crates/float-au`にAUv2の発見、instantiate、render、param列挙を実装。`BackendKind::Au`と統合し、sandbox子プロセスでAUを実行 | e9dea3b |

Phase 3.5 封(0025 closeout)は本 Phase 4 の直前に単独コミット(7ef1b85)。

-----

## 2. 設計書Phase 4項目の実装結果

| 設計書 Phase 4 項目 | 状態 | 実装 |
|---|---|---|
| 意味層稼働(ml-worker / EP フォールバック / 埋め込みキャッシュ) | 達成 | 0026 骨格 + 0027 推論・EP・キャッシュ |
| `AnalysisKind::Embedding` + 意味層の用途(類似/分散/意図推定) | 達成 | 0029 |
| VST3 実用化（パラメータ/state/preset/scan）とGUI埋め込み | 一部達成（GUIのプロセス間合成は研究課題） | 0030 |
| AU(macOS) | 達成 | 0031 |
| MIDI・ピアノロール | 達成 | 0032 |
| ソース分離・ノイズ除去 | 達成(軽量手法で経路実証、実モデルは将来) | 0033 |
| deadline-aware worker pool | 達成 | 0034 |
| 系統A データ工場ジョブ | 達成(合成信号で実証、実コーパスは将来) | 0028 |
| plugin sandbox プロセス | 既達成(Phase 4 前段 0016〜0023) | — |

-----

## 3. 中心となる設計原則の検証結果

- 意味層は、利用できれば機能を強化し、利用できなくても既存機能が成立する構成にした。`float-tools`は`MlWorkerSupervisor`を任意機能として保持し、worker不在時は意味解析の結果を空で返す。編集、プレビュー、RT処理は意味層なしで動作する（§2.3）。
- §2.4の説明可能性の境界を維持した。埋め込み座標を説明や提案カードに表示しない。類似検索はselectorとdistance、提案の分散はnearest distanceとStructuredDiff、意図推定はblob refとconfidenceを返す。説明の根拠には引き続き実測値とStructuredDiffを使う。
- RT処理の境界を維持した。外部プラグイン（VST3/AU）は子プロセスで実行し、ml-worker、埋め込み、ソース分離は非RTの非同期処理とした。これらの出力をRT再生、レンダリング、golden試験へ混入させない。deadline-aware worker poolは事前確保、seqlock、期限超過時のfallbackを用い、allocation-gated違反0を維持した。並列レンダリングは逐次処理とbit-exactであり、MIDI内蔵シンセもcallback内で割り当てず、bit-exactである。
- 人間とAIで同じCommandを使う原則をMIDIへ広げた。MIDI note CommandはCommandBusの5段処理、undo、StructuredDiff、注入境界、公開schema v4を満たす。
- §5.3の決定性の境界を維持した。埋め込みと分離の出力は非決定的な領域として扱い、golden/bit-exact契約から分離した。内蔵シンセとworker poolによる音声処理の決定性は別に検証した。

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

## 5. 検証結果（対象コミット: `e9dea3b`）

| 区分 | 結果 |
|---|---|
| workspace | `cargo test --workspace` 成功（60スイート）/ `cargo clippy --workspace --all-targets -- -D warnings` 成功 / `cargo fmt --all --check` 成功 |
| RT allocation-gated | 違反0。既存群 + `worker_pool_callback_path_is_allocation_free` / `worker_pool_graph_swap_stress_remains_allocation_free_on_rt_thread` / `midi_note_synth_callback_path_is_allocation_free` |
| 決定性 | `worker_pool_parallel_render_is_bit_exact_with_sequential_for_1_to_n_workers` / `midi_builtin_synth_is_bit_exact` |
| 意味層境界・注入 | `semantic_paths_keep_injection_text_as_data_and_cannot_elevate_policy` / `analysis_kind_embedding_degrades_without_worker` ほか |
| desktop | `npm test`（11件）/ `npx tsc -b` / `npm run build` は成功 |
| プラグイン | VST3: パラメータ/state/preset/scan(実 SDK ビルド)。AU: 実システム AU で発見+instantiate+render |

0030では、`bridge.cpp`のヘッダーパス（`base/`から`gui/iplugview.h`）と`createView`のシグネチャに誤りがあった。SDKなしのworktreeではスタブビルドによって検出されず、サブモジュールを含むmainの実SDKビルドで見つかり、コミット`fcb82af`で修正した。サブモジュール依存crateをSDKなしのworktreeでスタブビルドすると、統合時の不具合を見落とす場合がある。最終検証には依存サブモジュールを含む環境を使う。

-----

## 6. 当時の残課題と既知の限界

| 項目 | 内容 | 位置づけ |
|---|---|---|
| 実 CLAP 音声埋め込みモデル | 現状は fixture ONNX で推論経路のみ実証。意味層の弁別能は限定的 | モデル調達・配布ポリシー(model id/version × proxy hash × cache key 互換)を将来固定 |
| VST3 エディタ GUI クロスプロセス合成 | IPlugView ライフサイクル/ハンドル配線まで。子プロセスのネイティブビュー合成は未達 | 研究課題 |
| AU | AUv2 effect 中心。AUv3(app-extension)/ GUI は対象外 | 将来 |
| ソース分離/ノイズ除去 | 軽量 DSP で経路実証。実モデル(Demucs 等)未統合 | 将来(0027 EP 基盤に載せる) |
| データ工場 | 合成信号で実証。実権利クリアコーパス未投入、系統B(実軌跡 refine journal)連携未 | 将来(§8) |
| ローカル LLM | AI パートナーは外部 LLM + LLM2Fx 作法(Phase 3.5)。ローカル LLM 常駐は未着手 | On the horizon(NPU/GPU オフロード方針と併せ将来) |
| 実機サインオフ | 64トラックでの長時間動作、callback最悪処理時間、xrun率、保存後の強制終了からの復旧成功率。worker poolの性能はNullBackendでは測れず、実機で確認する | 実機測定が必要 |
| desktop手動確認 | 意味層UI、VST3 param UI、ピアノロール、VST3・AUの操作（`tauri dev`または署名ビルド） | 手動操作が必要 |

-----

## 7. Phase 4の完了判定

Phase 4のソフトウェア範囲（0026〜0034）はすべて実装・検証され、上表のテスト結果、RT allocation-gated違反0、意味層の境界維持を満たした。実機、実モデル、研究課題、手動操作に関する項目はソフトウェア範囲外として残り、この記録ではPhase 4をソフトウェア完了と判定した。
