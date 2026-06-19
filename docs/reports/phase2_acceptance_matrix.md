# Phase 2 受け入れマトリクス

作成日: 2026-06-12  
評価: 達成 / 部分達成 / 未達成

| ID | 条件 | 状態 | 自動検証・根拠 |
|---|---|---|---|
| P2-1 | Prompt Injection Boundary | 達成 | `prompt_injection_text_stays_data_and_cannot_elevate_policy`。注入文は`tracks[].name`だけに存在し、DeleteTrackはCore policyで拒否 |
| P2-2 | 外部MCP既定ProposeOnly | 達成 | stdio/UDS bridgeは`PermissionLevel::ProposeOnly`固定、既存Tool APIテスト |
| P2-3 | HTTP起動+接続token必須 | 達成 | `HttpAuthRegistry` + `serve_streamable_http`。発行済みtoken台帳、個別revoke、Bearer必須、127.0.0.1固定、Host/Origin検証 |
| P2-4 | destructiveはCore-owned確認 | 達成 | caller-controlled confirmation fieldなし。native dialog経路のみ`with_confirmation`を付与 |
| P2-5 | AI Commandにsession_id | 達成 | `Actor::AI{session_id}`、historyテスト、bridge adoptionテスト |
| P2-6 | capabilities version fields | 達成 | MCP/tool/command/project version + command/analysis kinds |
| P2-7 | PreviewFidelityがUI/Tool応答へ反映 | 達成 | analyze/render/compare全結果に型付きfidelity。提案カード表示 |
| P2-8 | scheduled→block event変換テスト | 達成 | `scheduled_events.rs`。境界127/128/255/256、同一sample順序 |
| P2-9 | LUFS reference test | 達成 | -23 dBFS peak 1 kHz sine = -26.263 LUFS、許容範囲-26.5..-26.0 |
| P2-10 | compare_preview + A/B state分離 | 達成 | `compare_preview_and_explain_do_not_mutate_project_state`。Web Audio A/B UI |
| P2-11 | mmap+先読み+underrun | 達成 | `StreamingProxy`: mapped f32 WAV、専用worker、atomic ring、miss silence/counter。`streaming_proxy.rs` |
| P2-12 | Phase 0/1回帰とgolden維持 | 達成 | `cargo test --workspace`、Clippy、Desktop test/typecheck/build。Exact tests継続 |

## Scope A-I

| Scope | 状態 | 備考 |
|---|---|---|
| A analyze_audio / DSP | 達成 | BS.1770 K-weighting/gating、short-term、true peak、5 bands、centroid、crest、silence、clipping |
| B preview / compare / A-B | 達成 | RT共通CompiledGraph実行。draftはProjectState dry-runのみ |
| C structured explain | 達成 | last change / batch dry-run。自然文生成なし |
| D CommandPolicy | 達成 | Core第4段。既存4 level、diff impact、destructive native confirmation |
| E external security | 部分達成 | HTTP/UDS peer credential実装。初回接続承認ダイアログを実HTTPクライアントで通す手動統合は未確認 |
| F injection boundary | 達成 | project stringsはtyped data field、Policy入力と分離 |
| G DraftStore operation | 達成 | 30分、100件、disconnect保持、status、UI cleanup |
| H RT/engine | 達成 | scheduler test、mmap ring、xrun集約field、並列化設計メモ |
| I UI | 達成 | proposal diff、A/B、fidelity、analysis delta、push revision/draft notifications、parameter metadata IPC |

## 手動確認

- 実MCP HTTP clientのinitialize/session継続、Origin拒否、token拒否。
- Core-owned初回接続承認UIの実操作。
- macOS実音声でA/B切替、終了/却下後に本再生へ影響しないこと。
- Vite単体ブラウザではTauri IPCが存在しないため、UI実画面は`tauri dev`またはdesktop
  buildで確認すること。
- desktop cold start/idle RAMと64-track実機負荷。CLI proxy値は実アプリ値の代用にしない。
- Windows audio/HTTP/peer credential相当は別途実機確認。
- `mmap-guard 0.2.0`はRust 1.89以上を要求するため、宣言MSRV 1.85でのビルドは未成立。
