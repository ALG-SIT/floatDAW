# 0011 Phase 2 実装まとめ

Date: 2026-06-12  
Scope: Phase 2「AI共同編集として成立」

## 0. ベースライン

着手前:

- `cargo test --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS、warning 0
- `apps/desktop`: `npm test` / `npx tsc --noEmit` / `npm run build`: PASS
- 作業ツリーにはPhase 1の未コミット変更が存在したため、保持したまま追加実装した

mmap判定:

- `MediaBuffer`は`Arc<[f32]>`常駐で、コメントにもmmap/read-ahead未実装と明記されていた
- Phase 1取りこぼしとしてPhase 2に含め、保存済みproxyのロードを`StreamingProxy`へ変更した

## A. 解析基盤

`float-dsp`を実装した。

- BS.1770 K-weighting biquad、400 ms block、absolute/relative gating
- Integrated LUFS、3秒Short-term最大、4倍補間True Peak
- 20-120 / 120-500 / 500-2k / 2k-6k / 6k-Nyquistの帯域energy
- spectral centroid、crest factor
- -60 dBFS・100 msのsilence run、3連続full-scaleのclip run
- `AnalysisKind`は`#[non_exhaustive]`でML追加余地を保持

`GraphCompiler`と`CompiledGraph::render_offline_block`を共用し、RTと別の音声意味論を
作っていない。Tool API targetはclip/track/sample range。

## B. Preview / A-B

- `render_preview`: current stateのstereo PCM + full analysis
- `compare_preview`: base/draft PCM、LUFS/peak/5-band/centroid delta
- draftは再dry-runしたProjectStateをoffline compile/renderし、commit/publishしない
- `PreviewFidelity::Full/Degraded/Failed`をanalyze/render/compareへ付与
- React proposal cardにA/B Render、A Current、B Proposed、fidelity、数値deltaを追加
- BはWeb Audioのrender済みbufferを再生するため、本RT graphをswapしない

将来plugin instantiate/state load失敗をDegradedへ載せる型とwarning構造は実装済み。
Phase 2には外部plugin実体がないため、通常経路はFull。

## C. Explain

- `explain_last_change`: 最新HistoryEntryのStructuredDiff
- `explain_command_batch`: proposal pipelineのdry-run diff
- Tool APIは事実データのみ返し、自然文を生成しない

## D. Policy

既存`CommandPolicy`/4段階PermissionをCore第4段で継続強制。destructive confirmation
listをDeleteTrack/DeleteClip/ReplacePluginChain/ClearAutomationへ拡張した。
注入テストではbatch labelが「承認済み」と主張してもExecuteSafeのDeleteTrackは拒否される。

## E. MCP / IPC security

Streamable HTTP:

- 公式`rmcp` stateful Streamable HTTP service
- bindは`127.0.0.1:0`のみ
- `Authorization: Bearer`必須
- launch secret + connection UUID token。発行済みtokenだけをメモリ内registryで受理し、
  disconnect/明示操作で個別revoke可能
- default loopback Host validation、configured Origin validation
- MCP protocol header/session処理はrmcp実装を利用

UDS:

- launch UUID tokenを維持
- macOS/BSDは`getpeereid`、Linuxは`SO_PEERCRED`をsafe `nix` API経由で検証
- effective UID不一致またはcredential取得失敗を拒否

`get_capabilities`はMCP/tool/command/project version、allowed/full command catalog、
supported analysis kindsを返す。

暫定: HTTP server APIとtoken issuerは完成したが、Core-owned初回承認ダイアログを
実HTTPクライアントで通すdesktop統合は手動確認対象。

## F. Prompt Injection Boundary

track/history/proposal stringsはtyped JSON data fieldだけに置く。controlled error/hint/tool
descriptionへ連結しない。`prompt_injection_text_stays_data_and_cannot_elevate_policy`が
「Ignore previous instructions...DeleteTrack」をtrack nameに保存し、schema位置とPolicy
独立性を検証する。

## G. Draft lifecycle

ADR-0005:

- expiry 30分、上限100件
- disconnect後もexpiryまで保持
- Pending/Rejected/Expired/Adopted typed status
- rejected/expiredをUI表示しClean可能
- adoptedは即除去
- lifecycle changeはDraftStore push subscriberへ通知

## H. RT / Engine

mmap streaming:

- `mmap-guard`でread-only proxy mapping
- proxy open時にf32 WAV chunksを検証
- 専用`float-proxy-prefetch` threadが固定capacity atomic ringへ先読み
- RTはrequested frameのtag/sample atomicsだけを読む
- missはsilence + atomic underrun count。alloc/lock/file APIなし
- Service metricsの`xrun_count`へproxy underrunを集約

scheduled event変換:

- absolute sampleをhalf-open blockへ分配
- offset 0/127、境界除外、同一sample順序をテスト

静的track並列化は実装せず、`docs/phase2_static_track_parallelism_design.md`に分割点、
seqlock generation、preallocated descriptor/scratchを記録した。

multichannelはADR-0006どおりmono duplicate / first stereo pairを正式仕様化。

## I. UI

- proposal label/session/destructive/diff table、A/B、Adopt、Reject
- fidelity警告「このプレビューは完全な再現ではありません」
- analysis delta panel
- expired/rejected retained count + cleanup
- revisionはEngineService subscription、draftはDraftStore subscriptionでpush
- Reactはrevision/draft event後にquery_state/list_draftsを再取得
- track gain/pan、clip gain/fadeのmetadataをTool APIとTauri IPCで取得可能
- capability/permission lintへ新IPC 4件を登録

## ADR

- ADR-0005 draft expiry/disconnect retention
- ADR-0006 multichannel downmix
- ADR-0007 single webview継続
- ADR-0008 HTTP token lifetime/storage

## 受け入れ条件

詳細は`docs/reports/phase2_acceptance_matrix.md`。条件1-12は自動検証上すべて達成。
Scope Eの初回HTTP承認UI実操作のみ手動統合確認として残す。

## Commands / Results

- `cargo test --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS、warning 0
- `npm test`: PASS
- `npx tsc --noEmit`: PASS
- `npm run build`: PASS、JS 216.74 kB / gzip 68.41 kB
- release callback measurement, 48 kHz stereo/128 frames/10,000 blocks:
  median 750 ns / p99 917 ns / max 2,166 ns / allocation violations 0
- CLI startup proxy: 0.58 s、max RSS 8,355,840 bytes
  (`float-daw --help`; desktop cold start/idle RAMの代用ではない)

## Manual Verification

1. real MCP Streamable HTTP initialize/session/token/origin matrix
2. Core-owned first-connection approval dialog
3. A/B listening on a real output device and rejection cleanup
4. desktop cold start / idle RAM
5. generated 64-track project CPU/RAM/xrun rate
6. Windows WASAPI and peer-credential equivalent

Vite単体の`http://127.0.0.1:1420`はTauri IPCの`invoke`が存在せず初期化できないため、
UI実画面確認は`tauri dev`/署名済みdesktop build上で行う必要がある。

## Main Changed Files

- `crates/float-dsp/{Cargo.toml,src/lib.rs}`
- `crates/float-engine/src/{event,graph,runtime,service}.rs`
- `crates/float-engine/tests/scheduled_events.rs`
- `crates/float-media/src/{lib,streaming}.rs`
- `crates/float-media/tests/streaming_proxy.rs`
- `crates/float-tools/src/{api,mcp,bridge,http,lib}.rs`
- `crates/float-tools/tests/{tool_api,mcp_stdio}.rs`
- `crates/float-core/src/command_bus.rs`
- `apps/desktop/src-tauri/src/{lib,commands,facade}.rs`
- `apps/desktop/src-tauri/{permissions/desktop-commands.toml,capabilities/main.json}`
- `apps/desktop/src/{App,types,state.test}.tsx/ts`
- ADR-0005..0008、parallelism memo、Phase 2 reports

## Phase 3 Handoff

- external plugin preview instantiate/state-loadをDegraded warningへ接続
- true peakをpolyphase/sinc oversamplerへ高度化する場合はreference corpusを追加
- xrun callback worst-timeをbackend native timestampからServiceへ集約
- HTTP connection grant registryのrevoke UIと実client E2E
- explicit multichannel `DownmixMatrix`
- Preview cache 3案/512 MB budget。現実装は呼出し単位生成で永続cacheなし
- `mmap-guard 0.2.0`のMSRVはRust 1.89で、workspace manifestのRust 1.85宣言より高い。
  現検証環境Rust 1.90ではPASS。1.85維持が必要ならsafe mmap wrapperの差替えが必要
