# 設計判断（ADR）

採用した方式、却下した方式、理由と制約を記録する。現在の構成は[システムの構成](../design/system-overview.md)を参照する。

| 内容 | ファイル |
| --- | --- |
| [ADR-NNNN: 決定の題名](0000-template.md) | `0000-template.md` |
| [ADR-0001: TempoMapの連続性を検証する](0001-tempo-map-continuity-validation.md) | `0001-tempo-map-continuity-validation.md` |
| [ADR-0002: 量子化誤差の符号](0002-quantize-error-sample-sign.md) | `0002-quantize-error-sample-sign.md` |
| [ADR-0003: Batch内の依存関係を順次検証する](0003-intra-batch-dependency-validation.md) | `0003-intra-batch-dependency-validation.md` |
| [ADR-0004: Draftの採用は信頼済みUIの操作とする](0004-draft-adoption-is-a-trusted-ui-action.md) | `0004-draft-adoption-is-a-trusted-ui-action.md` |
| [ADR-0005: Draftの有効期限と切断後の保持](0005-draft-expiry-and-disconnect-retention.md) | `0005-draft-expiry-and-disconnect-retention.md` |
| [ADR-0006: マルチチャンネル素材のproxy変換](0006-multichannel-downmix-policy.md) | `0006-multichannel-downmix-policy.md` |
| [ADR-0007: Phase 2も単一WebViewを使う](0007-phase2-single-webview-continuation.md) | `0007-phase2-single-webview-continuation.md` |
| [ADR-0008: MCP認証トークンの有効期間](0008-mcp-auth-token-lifetime.md) | `0008-mcp-auth-token-lifetime.md` |
| [ADR-0009: WorkspaceのMSRVをRust 1.89へ上げる](0009-raise-msrv-for-safe-mmap.md) | `0009-raise-msrv-for-safe-mmap.md` |
| [ADR-0010: Automation laneごとにtimebaseを選ぶ](0010-automation-lane-timebase.md) | `0010-automation-lane-timebase.md` |
| [ADR-0011: 固定トラック並列化とワーカー poolを延期する](0011-defer-static-track-parallelism.md) | `0011-defer-static-track-parallelism.md` |
| [ADR-0012: CLAPの動的ロードに伴うunsafe境界を隔離する](0012-isolate-clap-dynamic-loading-unsafe-boundary.md) | `0012-isolate-clap-dynamic-loading-unsafe-boundary.md` |
| [ADR-0013: SDKを使うVST3 ランタイムをPhase 4へ延期する](0013-defer-sdk-backed-vst3-runtime-to-phase4.md) | `0013-defer-sdk-backed-vst3-runtime-to-phase4.md` |
| [ADR-0014: 保持したCLAP プロセッサーのRT責任境界](0014-retained-clap-rt-responsibility-boundary.md) | `0014-retained-clap-rt-responsibility-boundary.md` |
| [ADR-0015: 外部プラグインのsandbox processモデル](0015-foreign-plugin-sandbox-process-model.md) | `0015-foreign-plugin-sandbox-process-model.md` |
| [ADR-0016: SandboxとのRT トランスポート](0016-sandbox-rt-transport.md) | `0016-sandbox-rt-transport.md` |
| [ADR-0017: Sandboxのheartbeatとcrash検出](0017-sandbox-heartbeat-and-crash-detection.md) | `0017-sandbox-heartbeat-and-crash-detection.md` |
| [ADR-0018: VST3 SDK bindingの選択](0018-vst3-sdk-binding-choice.md) | `0018-vst3-sdk-binding-choice.md` |
| [ADR-0019: Sandboxのoffline レンダリング方針](0019-sandbox-offline-render-policy.md) | `0019-sandbox-offline-render-policy.md` |
| [ADR-0020: Shared メモリによるSandbox audio トランスポート](0020-shared-memory-sandbox-audio-transport.md) | `0020-shared-memory-sandbox-audio-transport.md` |
| [ADR-0021: Sandbox トランスポートに固定レイテンシーを設けてjitterを吸収する](0021-fixed-latency-jitter-pdc-for-sandbox.md) | `0021-fixed-latency-jitter-pdc-for-sandbox.md` |
| [ADR-0022: Sandbox childのRT scheduling方針](0022-sandbox-child-rt-scheduling-policy.md) | `0022-sandbox-child-rt-scheduling-policy.md` |
| [ADR-0023: トランスポート実装後もインスタンス単位のSandboxを維持する](0023-per-instance-sandbox-process-gate-after-transport.md) | `0023-per-instance-sandbox-process-gate-after-transport.md` |
| [ADR-0024: VST3 SDK アダプターのbinding方針](0024-vst3-sdk-adapter-binding-plan.md) | `0024-vst3-sdk-adapter-binding-plan.md` |
| [ADR-0025: Sandbox トランスポート マッピングをメモリ ロックする](0025-locked-sandbox-transport-mapping.md) | `0025-locked-sandbox-transport-mapping.md` |
| [ADR-0026: バックエンドに依存しないプラグインパラメーター address](0026-backend-neutral-plugin-parameter-address.md) | `0026-backend-neutral-plugin-parameter-address.md` |
| [ADR-0027: Sandbox トランスポートのslackを設定可能にする](0027-configurable-sandbox-slack.md) | `0027-configurable-sandbox-slack.md` |
| [ADR-0028: VST3が利用できない場合のdegraded方針](0028-vst3-unavailable-degraded-policy.md) | `0028-vst3-unavailable-degraded-policy.md` |
| [ADR-0029: VST3 SDK exampleをCMakeでbuildする](0029-vst3-sdk-cmake-example-build.md) | `0029-vst3-sdk-cmake-example-build.md` |
| [ADR-0030: VST3 ABIをchild process ブリッジへ隔離する](0030-vst3-abi-child-process-bridge.md) | `0030-vst3-abi-child-process-bridge.md` |
| [ADR-0031: VST3 IBStream 状態をblobとして保存する](0031-vst3-ibstream-state-blobs.md) | `0031-vst3-ibstream-state-blobs.md` |
| [ADR-0032: Sandbox プラグインのhealth状態を表示する](0032-sandbox-plugin-health-surfacing.md) | `0032-sandbox-plugin-health-surfacing.md` |
| [ADR-0033: VST3のteardown順序を定める](0033-vst3-formal-teardown-sequencing.md) | `0033-vst3-formal-teardown-sequencing.md` |
| [ADR-0034: Shared メモリで任意のVST3 パラメーターを駆動する](0034-generalised-vst3-parameter-driving-shm.md) | `0034-generalised-vst3-parameter-driving-shm.md` |
| [ADR-0035: 動的レイテンシーの変更時にPDCを再解決する](0035-non-zero-dynamic-latency-pdc-resolution.md) | `0035-non-zero-dynamic-latency-pdc-resolution.md` |
| [ADR-0036: Sandboxの期限超過時はbypassへ切り替える](0036-rt-jitter-deadline-bypass-fallback-sandbox.md) | `0036-rt-jitter-deadline-bypass-fallback-sandbox.md` |
| [ADR-0037: MCP 2026-07-28仕様への移行を保留する](0037-mcp-2026-07-28-spec-hold.md) | `0037-mcp-2026-07-28-spec-hold.md` |
| [ADR-0038: レイテンシー clampを警告として表す](0038-latency-clamp-warning-representation.md) | `0038-latency-clamp-warning-representation.md` |
| [ADR-0039: refine_draftを独立したWrite操作にする](0039-refine-draft-as-independent-write-operation.md) | `0039-refine-draft-as-independent-write-operation.md` |
| [ADR-0040: Desktopの起動処理をmain スレッド外で行う](0040-desktop-startup-off-main-thread.md) | `0040-desktop-startup-off-main-thread.md` |
| [ADR-0041: 時間と拍子の投影はCoreの契約に従う](0041-core-time-projection-contract.md) | `0041-core-time-projection-contract.md` |
| [ADR-0054: MIDI入力にmidirを使う](0054-midi-input.md) | `0054-midi-input.md` |
| [ADR-0080: AI provider、提案経路、認証情報の境界](0080-ai-provider-boundary-and-credentials.md) | `0080-ai-provider-boundary-and-credentials.md` |
| [ADR-0089: Projectless homeと隔離されたプラグイン エディター](0089-project-hub-and-plugin-editors.md) | `0089-project-hub-and-plugin-editors.md` |
| [ADR-0090: Samplerのmedia参照をプロジェクト modelで管理する](0090-sampler-media-references.md) | `0090-sampler-media-references.md` |
| [ADR-0091: 停止中もTimelineを除いたグラフをレンダリングする](0091-stopped-transport-still-renders.md) | `0091-stopped-transport-still-renders.md` |
| [ADR-0092: 内蔵サンプラーは最も近いルート音のゾーンを選び、サンプル未設定時は無音にする](0092-builtin-sampler-zone-mapping.md) | `0092-builtin-sampler-zone-mapping.md` |
| [ADR-0093: Mix Predictor v2は攪乱されたトラックを基準状態へ戻す](0093-mix-restore-contract-v2.md) | `0093-mix-restore-contract-v2.md` |
| [ADR-0094: 楽曲制作中に読み込み済みプラグインのインスタンスを保持する](0094-plugin-production-lifecycle.md) | `0094-plugin-production-lifecycle.md` |
| [ADR-0095: 稼働中プラグインstateのcaptureをユーザーUndo履歴から分離する](0095-plugin-state-capture-and-undo.md) | `0095-plugin-state-capture-and-undo.md` |
| [ADR-0096: Hostが解決した楽器の検証とAutomation終了時の変更表示](0096-host-resolved-instrument-validation.md) | `0096-host-resolved-instrument-validation.md` |
| [ADR-0097: Windows上のVST3エディタでview単位のDPIを扱う](0097-windows-vst3-editor-dpi.md) | `0097-windows-vst3-editor-dpi.md` |
| [ADR-0098: オフライン描画前に未準備の外部プロセッサーを準備する](0098-offline-foreign-plugin-preparation.md) | `0098-offline-foreign-plugin-preparation.md` |
| [ADR-0099: Factory demoをCommand マニフェストと同梱stemで構成する](0099-factory-demo-manifests.md) | `0099-factory-demo-manifests.md` |
| [ADR-0100: 全ファイルのスペクトル要約を較正する](0100-whole-file-spectrum-analysis.md) | `0100-whole-file-spectrum-analysis.md` |
| [ADR-0101: 音高変更・伸縮の事前計算でメディア全体を読む](0101-complete-media-for-pitch-precompile.md) | `0101-complete-media-for-pitch-precompile.md` |
| [ADR-0102: 安定化待ち前にcontrol スレッドからoffline VST3 componentをresetする](0102-reset-offline-vst3-before-settling.md) | `0102-reset-offline-vst3-before-settling.md` |
| [ADR-0103: 外部プラグインを有効化する前にネイティブ offline modeを選ぶ](0103-native-offline-plugin-processing-modes.md) | `0103-native-offline-plugin-processing-modes.md` |
| [ADR-0104: オフラインクリップ描画でmedia全体を読む](0104-complete-media-for-offline-clip-render.md) | `0104-complete-media-for-offline-clip-render.md` |
| [ADR-0105: サンプル レートごとに再生proxyを分けて公開する](0105-immutable-rate-scoped-playback-proxies.md) | `0105-immutable-rate-scoped-playback-proxies.md` |
| [ADR-0106: レート変換時に音源範囲と絶対時刻を更新する](0106-resample-all-sample-domain-project-ranges.md) | `0106-resample-all-sample-domain-project-ranges.md` |
| [ADR-0107: Windows/Linuxで`.floatproj`を単一ファイル形式にする](0107-single-file-project-container.md) | `0107-single-file-project-container.md` |
| [ADR-0108: 新規プロジェクトは全OSで単一ファイルの`.floatproj`にする](0108-single-file-project-on-every-os.md) | `0108-single-file-project-on-every-os.md` |
| [ADR-0109: 共通の制作SkillsとAgent API](0109-shared-production-skills-api.md) | `0109-shared-production-skills-api.md` |
| [ADR-0110: AIパートナーのハーネス](0110-partner-harness.md) | `0110-partner-harness.md` |
| [ADR-0111: 外部プラグインの音色を画面を開かずに読み込む](0111-plugin-sounds-without-ui.md) | `0111-plugin-sounds-without-ui.md` |
| [ADR-0112: 読み込んだプラグイン音色の保存と音声検索](0112-captured-plugin-sound-search.md) | `0112-captured-plugin-sound-search.md` |
| [ADR-0113: ループのローカル検索とパネルの共通操作](0113-loop-library-search-and-docked-workspace.md) | `0113-loop-library-search-and-docked-workspace.md` |
| [ADR-0114: 音声書き出しをFFmpegなしで行う](0114-native-audio-export-encoders.md) | `0114-native-audio-export-encoders.md` |
| [ADR-0115: 外部ACPエージェントをPartner画面から使う](0115-external-acp-partners.md) | `0115-external-acp-partners.md` |
| [ADR-0117: 複数ファイルの読み込み、MIDIファイル、ファイルが持つテンポ](0117-multi-file-import-midi-and-declared-tempo.md) | `0117-multi-file-import-midi-and-declared-tempo.md` |
| [ADR-0118: Partnerの長時間処理と観測根拠を分離する](0118-partner-observation-provenance-and-long-running-tools.md) | `0118-partner-observation-provenance-and-long-running-tools.md` |
| [ADR-0119: 切断後の解析結果と書き出しartifactの由来を回収する](0119-durable-analysis-jobs-and-export-artifacts.md) | `0119-durable-analysis-jobs-and-export-artifacts.md` |
| [ADR-0125: コードトラックとキー](0125-chord-track-and-key-signatures.md) | `0125-chord-track-and-key-signatures.md` |
| [ADR-0126: トラックヘッダーの横フェーダーとダブルクリックによる数値入力](0126-track-header-fader-and-double-click-entry.md) | `0126-track-header-fader-and-double-click-entry.md` |
| [ADR-0132: Undoで戻せる編集は承認なしで反映する](0132-reversible-edits-need-no-approval.md) | `0132-reversible-edits-need-no-approval.md` |
| [ADR-0136: MIDIファイルの書き出し](0136-midi-file-export.md) | `0136-midi-file-export.md` |
| [ADR-0137: 操作レベル（かんたん／詳細）](0137-operation-level-easy-advanced.md) | `0137-operation-level-easy-advanced.md` |
| [ADR-0138: Jevと好みの記憶を廃止する](0138-retire-jev-and-partner-memory.md) | `0138-retire-jev-and-partner-memory.md` |
| [ADR-0139: 内蔵Partnerの自律編集](0139-partner-autonomy.md) | `0139-partner-autonomy.md` |
| [ADR-0140: プラグイン形式の対応レベルと「実験的」の意味](0140-plugin-support-levels.md) | `0140-plugin-support-levels.md` |
| [ADR-0142: 外部CLAPの検出](0142-external-clap-discovery.md) | `0142-external-clap-discovery.md` |
| [ADR-0143: 外部CLAPのロード対象と子プロセスの境界](0143-external-clap-resolver.md) | `0143-external-clap-resolver.md` |
| [ADR-0144: 表示に依存しない実行基盤を分ける](0144-float-runtime-crate.md) | `0144-float-runtime-crate.md` |
