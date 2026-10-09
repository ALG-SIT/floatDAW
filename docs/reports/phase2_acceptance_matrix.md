# Phase 2 受け入れマトリクス

作成日: 2026-06-12
評価: 達成 / 部分達成 / 未達成

| ID | 条件 | 状態 | 自動検証・根拠 |
|---|---|---|---|
| P2-1 | プロンプトインジェクションの境界 | 達成 | `prompt_injection_text_stays_data_and_cannot_elevate_policy`。注入文は`tracks[].name`だけに存在し、DeleteTrackはCoreのpolicyで拒否される |
| P2-2 | 外部MCPの既定はProposeOnly | 達成 | stdio/UDS bridgeは`PermissionLevel::ProposeOnly`に固定される。既存のTool APIテストで確認 |
| P2-3 | HTTP起動時に接続tokenを必須とする | 達成 | `HttpAuthRegistry` と `serve_streamable_http`。発行済みtoken台帳、個別のrevoke、Bearer必須、127.0.0.1に固定、Host/Origin検証 |
| P2-4 | 破壊的操作はCoreが確認を管理する | 達成 | 呼び出し側が制御する確認フィールドはない。native dialogの経路だけが`with_confirmation`を付与する |
| P2-5 | AIのCommandにsession_idを付ける | 達成 | `Actor::AI{session_id}`。historyテストとbridgeの採用テストで確認 |
| P2-6 | capabilitiesにversionフィールドを持つ | 達成 | MCP/tool/command/projectのversionと、command/analysisの種類 |
| P2-7 | PreviewFidelityをUIとTool応答に反映する | 達成 | analyze/render/compareの全結果が型付きのfidelityを持つ。提案カードに表示する |
| P2-8 | scheduledからblockへのevent変換テスト | 達成 | `scheduled_events.rs`。境界127/128/255/256、同一sampleの順序 |
| P2-9 | LUFSの基準値テスト | 達成 | -23 dBFS peakの1 kHz sineは、-26.263 LUFS。許容範囲は-26.5〜-26.0 |
| P2-10 | compare_previewとA/B状態の分離 | 達成 | `compare_preview_and_explain_do_not_mutate_project_state`。Web Audio A/B UI |
| P2-11 | mmap、先読み、underrun | 達成 | `StreamingProxy`。mapped f32 WAV、専用worker、atomic ring、miss時は無音とカウンタ。`streaming_proxy.rs` |
| P2-12 | Phase 0/1の回帰とgoldenの維持 | 達成 | `cargo test --workspace`、Clippy、Desktopのtest/typecheck/build。完全一致を見るテストは継続 |

## Scope A-I

| Scope | 状態 | 備考 |
|---|---|---|
| A analyze_audio / DSP | 達成 | BS.1770のK-weighting/gating、short-term、true peak、5 bands、centroid、crest、silence、clipping |
| B preview / compare / A-B | 達成 | RT共通のCompiledGraph実行。draftはProjectStateのdry-runのみ |
| C structured explain | 達成 | last change / batch dry-run。自然文の生成はしない |
| D CommandPolicy | 達成 | Coreの第4段。既存の4レベル、diff impact、破壊的操作のnative確認 |
| E external security | 部分達成 | HTTP/UDSのpeer認証情報は実装済み。初回接続承認ダイアログを実HTTPクライアントで通す統合は、手動確認に残る |
| F injection boundary | 達成 | project文字列はtyped data fieldであり、Policyの入力とは分離している |
| G DraftStore operation | 達成 | 30分、100件、disconnect時の保持、status、UI cleanup |
| H RT/engine | 達成 | scheduler test、mmap ring、xrun集約field、並列化の設計メモ |
| I UI | 達成 | proposal diff、A/B、fidelity、analysis delta、revisionとdraftの通知のpush、parameter metadata IPC |

## 手動確認が残る項目

- 実MCP HTTP clientでのinitialize、session継続、Origin拒否、token拒否。
- Coreが管理する初回接続承認UIの実操作。
- macOSの実音声でのA/B切り替え。終了・却下後に本再生へ影響しないこと。
- Vite単体のブラウザではTauri IPCが存在しないため、UIの実画面は`tauri dev`またはdesktop buildで確認する。
- desktopのcold start、idle RAM、64トラックの実機負荷。CLIの代理値は、実アプリの値の代用にしない。
- Windowsのaudio、HTTP、peer認証情報相当の確認は、別途実機で行う。
- `mmap-guard 0.2.0`はRust 1.89以上を要求する。そのため、宣言しているMSRV 1.85でのビルドは成立していない。
