# Partner履歴監査からの信頼性修正 — 2026-10-23

## 状態と対象

**実装・独立再レビュー・Mac Studioローカル検証は完了。Ozone実機とremote CIは未完了。**

作業場所はMac Studioの`/Volumes/FastSSD02/dev/floatAIDAW`、ブランチ`fix/partner-history-audit-20261023`。ユーザーの楽曲は編集せず、生成した専用fixtureで検証した。commit/push、PR作成、インストール済みアプリの更新はしていない。sourceのdebug実行ファイルを実際にbuildし起動した。

判断の詳細: [ADR-0118](../adr/0118-partner-observation-provenance-and-long-running-tools.md)。本書は開発上の不具合と検証記録であり、個別楽曲の制作記録ではない。

## 変更と理由

1. **長時間MCP呼出し**: progress tokenがある場合は10秒ごとに標準progressを送り、最終結果を同じworkerから一度だけ返す。通知失敗でも処理を再実行せず、通知送信が停止しても完了結果を返す。helperだけでなく実HTTP/SSE往復を検証した。
2. **利用制限・認証・接続**: 安全なindicatorから分類する。通常usage通知、window名、期限切れquota、以前のprompt attemptで認証失敗を隠さない。絶対時刻と相対retry秒数を分ける。プロバイダ自由文、パス、秘密を画面へ複製しない。
3. **AU復元値の誤報防止**: metadata defaultと現在値を分離。Agent操作へ明示的な`read_live_values: true`を追加し、AUを非RTで最大128値まで順次読む。値の出典は`live`／`project_override`／`unobserved`。未観測の外部値はnull。読取前後のrevision/generationを検査し、非atomicであることを返す。既存GUI投影は維持した。
4. **制作の再開**: 新しい保存APIは増やさず既存production sessionのplan/records/evidenceを使う。工程の完了・未完了、次操作、返却ID、project/session revisionを記録し、許可済み工程の不要な再確認を避ける。sound-selectionには保存状態・明示的live読戻し・復元・発音の区別を記載した。
5. **測定の根拠**: Backend→TypeScript→Reactで測定revision、現在の観測revision、signal scope、範囲、曲末、fidelity、truncation、clipping区間数を保持。scopeはproject mix／isolated track／isolated clipだけを採用。計画件数を実投入件数にせず、部分解析や単一track/clipを全曲mixや最終WAVの根拠にしない。
6. **文脈圧縮の回帰**: 全体テストで成功ToolResultがmodelの読む前にelideされることを実requestから確認した。直近assistant tool-call以降の応答群をsoft圧縮から保持し、次turnでは古い観測として再び圧縮できる。固定Skillの重複説明も削りrootを3964 bytesに抑えた。hard context上限・既存assertion・権限は緩和していない。

## 委任と統合

- Codex CLI（起動指定`gpt-6-luna`）: 長時間MCP処理、測定活動と制作Skills、文脈圧縮、独立レビュー。childの自己表示はGPT-6系の場合があり、起動指定と自己申告を混同しない。
- Antigravity: 実行ログでGemini 3.8 Flash Mediumを確認。エラー分類と初回独立レビュー。
- Claude Code: OAuth失効により担当Cの呼出しが失敗したため、使用成功として扱わずCodexへ移した。`claude-sonnet-evidence.md`というhandoff名は当初の割当名であり、実担当はCodexである。
- nox: 設計と境界、AU調査・読戻し実装、MCP実HTTP RED/GREENとbackpressure修正、quotaレビュー修正、UI配線、fixture、integrationと最終gateを担当。
- 初回レビュー4件と最終レビューのscope欠落を修正し、独立再レビューは`passed: true`、security/logicの残指摘0。レビュー自体は静的確認、テストの再実行は親が通常SSHで行った。

## 最終検証結果

| コマンド／経路 | 実行結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace` | 1833 passed、0 failed、21 ignored（124個のtest-result集計、doc-testを含む） |
| `cd apps/desktop && npm run build` | 成功 |
| `cd apps/desktop && npm test` | Vitest 95 files／938 tests成功、追加Node test 24成功 |
| `cargo build -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins` | 成功 |
| `bash scripts/agent_accept.sh --work /Volumes/FastSSD02/dev/floatAIDAW/tmp/nox-audit-0118/final-agent-accept --keep` | 成功。48 kHz／2ch、48640 frames、peak 0.5、RMS 0.35358595848083496、dropped 0、non-finite 0、discontinuities 0 |
| Apple AU child parameter/state roundtrip | 成功（`au_child_applies_parameter_events_and_roundtrips_state`） |
| Apple AU保存・runtime再起動後のAgent読戻し | `aufx:lmtr:appl`のPre-Gain: 指定6.0、再起動後6.0、出典live、atomic=false |
| production checkpoint再起動 | session IDと未完了工程mix/export/final_wav_verificationが残ることを確認 |
| Chromium React表示fixture | 測定revision・scope・範囲・fidelity・clipping・部分解析が読めることをtext/geometryと画像で確認。provider呼出し0 |
| `git diff --check`／追加行static scan | 成功／対象パターン検出0。未追跡sourceは独立レビューに含めた |

ignoredを成功件数に含めない。headlessはNullBackendと生成したsine素材を使った経路検証で、実オーディオ機器や楽曲の音質評価ではない。UI画像はモックイベントのレイアウト検証で、数値を実測音声の証拠として使わない。受け入れruntimeの終了とdiscovery撤去を確認した。

### RED→GREENと統合時の発見

- AU metadata defaultの誤報、live readback優先、明示overrideへのfallbackを回帰テスト化した。
- MCPの実HTTP進捗と通知停止ケースは、元実装で失敗を確認してから修正した。最終workspaceにも含まれる。
- quotaの通常通知、期限、HTTP status、retry秒数、prompt再試行のstale状態を個別にRED→GREENとした。
- 測定provenanceのparserとReactの欠落、さらにscopeの欠落は既存動作でREDを確認し、Backend6件／関連UI33件でGREEN。その後全体gateを再実行した。
- 途中のworkspace失敗を偶発扱いにせず、2件の実requestを調査して最新応答の圧縮を修正。続く1件は常駐promptの増加による古い測定のelideを確認し、Skillを短縮した。最終workspaceは全件成功。
- Codexのworkspace sandboxではUnix socketを使うbootがPermissionDenied、network初期化がmacOS system-configuration panicになるケースがあった。親の通常SSHで同じテストを実行し、sandbox制約と製品不具合を分離した。権限やsandboxを解除していない。

## 根拠の場所

機械ログとfixtureはignoredの`tmp/nox-audit-0118/`にある。

- `verified-{fmt,clippy,workspace-tests,frontend-build,frontend-tests}.log`
- `verification-summary.json`、`tested-source-sha256.json`（対象source 20 filesのSHA-256）
- `headless-acceptance.json`、`au-native-roundtrip.log`、`au-live-green.log`
- `final-agent-accept.log`、`final-agent-accept/capture.json`と`analyze.json`
- `mcp-{wire-red,wire-green,stall-red,all-green}.log`
- `analysis-request-debug.log`、`import-request-debug.log`、`prompt-budget-green.log`
- `scope-{backend-red,backend-green,ui-red,ui-green}.log`
- `acp-measurement-ui.png`、`acp-measurement-ui.json`、`ui-fixture/`

handoffとphase summaryはignoredの`docs/ai/`へ保存し、開発上の決定と最終結果は追跡対象の本書とADRにも残した。private launch discoveryや認証tokenは本書へ転記しない。

## 未解決・未検証

1. **Ozone Maximizer AU**: bundleの存在とAudioComponent registryでの発見は別。SSHのregistryで見つからず、licensed vendor実機試験は未検証。Apple AU成功からOzoneの復元成功を推測しない。
2. **切断後の結果回復**: 今回は同一接続の進捗・結果待機を改善した。durable job/resultを導入しておらず、接続断・process再起動後の結果取得は保証しない。
3. **最終WAVとrevision**: 現行export statusがjob ID／出力revisionを返さない場合、その対応を捏造しない。厳密なartifact provenanceは別機能が必要。
4. **実モデルでの長時間制作と聴取**: 本番providerと実曲での再制作・完成音声の聴取・vendor GUIの復元確認は未実行。本修正を楽曲完成報告に置き換えない。
5. **配布・remote CI**: 未commit/push、GitHub Actions未実行、インストール済みアプリ未更新。PR化・配布の際はこのブランチのexact commitに対してCIと対象vendor環境のgateを実行する。
