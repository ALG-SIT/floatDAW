# 0011 Phase 2 実装のまとめ

日付: 2026-06-12
範囲: Phase 2「AI 共同編集として成立」

## 0. ベースライン

着手前の状態:

- `cargo test --workspace`: 成功
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功、警告0件
- `apps/desktop`: `npm test`、`npx tsc --noEmit`、`npm run build` は成功
- 作業ツリーには Phase 1 の未コミットの変更があった。それらは保持したまま、追加の実装を行った。

mmap の判定:

- `MediaBuffer` は `Arc<[f32]>` で常駐しており、コメントにも mmap と read-ahead が未実装と明記されていた。
- Phase 1 から持ち越した未実装項目として Phase 2 で扱い、保存済みのプロキシの読み込みを `StreamingProxy` に変更した。

## A. 解析基盤

`float-dsp` を実装した。

- BS.1770 の K-weighting の biquad、400 ms のブロック、絶対値と相対値のゲーティング
- Integrated LUFS、3秒の Short-term の最大値、4倍のオーバーサンプリングによる True Peak
- 帯域のエネルギー: 20-120 / 120-500 / 500-2k / 2k-6k / 6k-Nyquist
- スペクトル重心、クレストファクター
- −60 dBFS が 100 ms 続く無音区間、3連続のフルスケールのクリップ区間
- `AnalysisKind` は `#[non_exhaustive]` とし、将来の機械学習による解析を追加する余地を残す

`GraphCompiler` と `CompiledGraph::render_offline_block` を共用する。RT のものと別の音声の意味論は作らない。Tool API の対象は、クリップ、トラック、サンプル範囲である。

## B. プレビューと A/B

- `render_preview`: 現在の状態のステレオ PCM と、完全な解析の結果を返す。
- `compare_preview`: base と draft の PCM を比べ、LUFS、ピーク、5帯域、重心の差分を返す。
- draft は、再度 dry-run した ProjectState をオフラインでコンパイルし、レンダリングする。コミットも公開もしない。
- `PreviewFidelity::Full/Degraded/Failed` を、解析、レンダリング、比較のそれぞれに付与する。
- React の提案カードに、A/B のレンダリング、A（現在）、B（提案）、忠実度、数値の差分を追加した。
- B は Web Audio でレンダリング済みのバッファを再生する。そのため、本番の RT グラフは入れ替えない。

将来、プラグインのインスタンス化や状態の読み込みに失敗したときに Degraded へ載せる型と警告の構造は実装済み。Phase 2 には外部プラグインの実体がないため、通常の経路は Full になる。

## C. Explain

- `explain_last_change`: 最新の HistoryEntry の StructuredDiff を返す。
- `explain_command_batch`: 提案のパイプラインの dry-run の差分を返す。
- Tool API は事実のデータだけを返し、自然文は生成しない。

## D. ポリシー

既存の `CommandPolicy` と、4段階の権限を、Core の第4段で継続して強制する。破壊的操作の確認の対象を、DeleteTrack、DeleteClip、ReplacePluginChain、ClearAutomation に拡張した。
注入のテストでは、バッチのラベルが「承認済み」と主張しても、ExecuteSafe の DeleteTrack は拒否されることを確かめている。

## E. MCP と IPC のセキュリティ

Streamable HTTP:

- 公式の `rmcp` による、状態を持つ Streamable HTTP のサービス。
- bind は `127.0.0.1:0` のみ。
- `Authorization: Bearer` が必須。
- 起動時のシークレットと接続の UUID のトークン。発行済みのトークンだけを、メモリ内のレジストリで受け付ける。切断、または明示的な操作で、個別に取り消せる。
- 既定のループバックの Host の検証と、設定された Origin の検証。
- MCP のプロトコルのヘッダとセッションの処理は、rmcp の実装を使う。

UDS:

- 起動時の UUID のトークンを維持する。
- macOS と BSD は `getpeereid`、Linux は `SO_PEERCRED` で検証する。どちらも安全な `nix` の API を経由する。
- 実効 UID が一致しない場合、または認証情報を取得できない場合は拒否する。

`get_capabilities` は、MCP、ツール、コマンド、プロジェクトのバージョン、許可されたコマンドの一覧と全カタログ、対応する解析の種類を返す。

未検証の範囲: HTTP サーバの API とトークンの発行は完成している。しかし、Core が所有する初回の承認ダイアログを、実際の HTTP クライアントで通す、デスクトップとの統合は手動で確認する対象である。

## F. プロンプトインジェクションの境界

トラック、履歴、提案の文字列は、型付きの JSON のデータフィールドにだけ置く。固定のエラー、ヒント、ツールの説明には連結しない。
`prompt_injection_text_stays_data_and_cannot_elevate_policy` は、「Ignore previous instructions...DeleteTrack」をトラック名として保存し、スキーマ上の位置と、ポリシーの独立性を検証する。

## G. 下書きのライフサイクル

ADR-0005:

- 有効期限は30分、上限は100件。
- 切断の後も、期限が来るまで保持する。
- 状態は型付きで、Pending、Rejected、Expired、Adopted の4種類。
- Rejected と Expired は UI に表示し、消去できる。
- Adopted は即座に除去する。
- 状態の変化は、DraftStore の push の購読者に通知する。

## H. RT とエンジン

mmap によるストリーミング:

- `mmap-guard` で、読み取り専用のプロキシのマッピングを行う。
- プロキシを開くときに、f32 の WAV のチャンクを検証する。
- 専用の `float-proxy-prefetch` スレッドが、固定容量のアトミックなリングへ先読みする。
- RT は、要求されたフレームのタグとサンプルのアトミック変数だけを読む。
- 読み込みが間に合わない場合（miss）は無音とし、アトミックな underrun のカウントを増やす。alloc、lock、ファイル API は使わない。
- Service のメトリクスの `xrun_count` に、プロキシの underrun を集約する。

スケジュールされたイベントの変換:

- 絶対サンプルを、半開区間のブロックへ分配する。
- オフセットの 0 と 127、境界の除外、同じサンプル内の順序をテストしている。

静的なトラックの並列化は実装していない。分割点、seqlock の世代、事前に確保したディスクリプタとスクラッチは、`docs/phase2_static_track_parallelism_design.md` に記録した。

マルチチャンネルは、ADR-0006 のとおり、モノラルの複製と最初のステレオのペアを正式な仕様とした。

## I. UI

- 提案のラベル、セッション、破壊的操作、差分の表、A/B、採用、却下。
- 忠実度の警告:「このプレビューは完全な再現ではありません」
- 解析の差分のパネル。
- 期限切れと却下された下書きの保持件数と、消去の操作。
- リビジョンは EngineService の購読、下書きは DraftStore の購読によりプッシュされる。
- React は、リビジョンや下書きのイベントの後に、query_state と list_drafts を再取得する。
- トラックのゲインとパン、クリップのゲインとフェードのメタデータを、Tool API と Tauri IPC で取得できる。
- capability と permission の lint に、新しい IPC を4件登録した。

## ADR

- ADR-0005: 下書きの有効期限と、切断後の保持
- ADR-0006: マルチチャンネルのダウンミックス
- ADR-0007: シングルウェブビューの継続
- ADR-0008: HTTP トークンの有効期間と保管

## 受け入れ条件

詳細は `docs/reports/phase2_acceptance_matrix.md`。条件1〜12は、自動検証ではすべて達成している。
Scope E の初回の HTTP 承認 UI の実操作だけは、手動の統合確認として残す。

## コマンドと結果

- `cargo test --workspace`: 成功
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功、警告0件
- `npm test`: 成功
- `npx tsc --noEmit`: 成功
- `npm run build`: 成功、JS 216.74 kB / gzip 68.41 kB
- リリースビルドでのコールバックの計測（48 kHz、ステレオ、128フレーム、10,000ブロック）:
  median 750 ns / p99 917 ns / max 2,166 ns / allocation violations 0
- CLI の起動時間の代用値: 0.58 s、最大 RSS 8,355,840 bytes
  （`float-daw --help`。デスクトップのコールドスタートとアイドル時のメモリの代用ではない）

## 手動での検証

1. 実際の MCP Streamable HTTP の、initialize、セッション、トークン、Origin の組み合わせの確認
2. Core が所有する、初回接続の承認ダイアログ
3. 実際の出力デバイスでの A/B の試聴と、却下後の消去
4. デスクトップのコールドスタートとアイドル時のメモリ
5. 生成した64トラックのプロジェクトでの CPU、メモリ、xrun の発生率
6. Windows の WASAPI と、ピア認証情報に相当する検証

Vite 単体の `http://127.0.0.1:1420` では、Tauri IPC の `invoke` が存在しないため初期化できない。そのため、UI の実画面の確認は、`tauri dev` または署名済みのデスクトップのビルドで行う必要がある。

## 主な変更ファイル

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
- ADR-0005〜0008、並列化のメモ、Phase 2 のレポート

## Phase 3 への引き継ぎ

- 外部プラグインのプレビューのインスタンス化と状態の読み込みを、Degraded の警告へ接続する。
- true peak を polyphase または sinc のオーバーサンプラーに高度化する場合は、参照用のコーパスを追加する。
- xrun のコールバックの最悪時間を、バックエンドのネイティブのタイムスタンプから Service へ集約する。
- HTTP の接続の許可レジストリの取り消し UI と、実際のクライアントによる E2E。
- 明示的なマルチチャンネルの `DownmixMatrix`。
- プレビューのキャッシュ: 3案と 512 MB の予算を検討する。現実装は呼び出しごとに生成し、永続的なキャッシュはない。
- `mmap-guard 0.2.0` の MSRV は Rust 1.89 で、workspace のマニフェストで宣言している Rust 1.85 より高い。現在の検証環境の Rust 1.90 では成功している。1.85 を維持する必要がある場合は、安全な mmap のラッパーを差し替える必要がある。
