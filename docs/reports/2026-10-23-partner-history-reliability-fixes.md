# Partner履歴監査からの信頼性修正 — 2026-10-23

## 状態と対象

**第1・第2段階の実装・独立再レビュー・Mac Studioローカル最終検証は完了。Draft PR #50。remote CIと配布用bundleは別gateとして確認する。**

作業場所はMac Studioの`/Volumes/FastSSD02/dev/floatAIDAW`、ブランチ`fix/partner-history-audit-20261023`。ユーザーの楽曲は編集せず、生成した専用fixtureで検証した。第1段階は`d0e64c7`としてcommit/pushし、Draft PR #50を作成した。CI設定の修正は`8ab20f7`。インストール済みアプリの更新はまだしていない。以下の最終検証表は第1段階のsourceをdebug buildして起動した結果であり、後続のdurable job／export変更の最終結果ではない。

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

## 第1段階の最終検証結果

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

## 第1段階終了時点の未解決・未検証（現在の解消状況は第2段階を参照）

1. **Ozone Maximizer AU**: bundleの存在とAudioComponent registryでの発見は別。SSHのregistryで見つからず、licensed vendor実機試験は未検証。Apple AU成功からOzoneの復元成功を推測しない。
2. **切断後の結果回復**: 今回は同一接続の進捗・結果待機を改善した。durable job/resultを導入しておらず、接続断・process再起動後の結果取得は保証しない。
3. **最終WAVとrevision**: 現行export statusがjob ID／出力revisionを返さない場合、その対応を捏造しない。厳密なartifact provenanceは別機能が必要。
4. **実モデルでの長時間制作と聴取**: 本番providerと実曲での再制作・完成音声の聴取・vendor GUIの復元確認は未実行。本修正を楽曲完成報告に置き換えない。
5. **配布・remote CI**: 第1段階をcommit/pushしてDraft PR #50を作成した。`8ab20f7`のActionsでchanges・macOS build・Miriの成功を確認したが、全jobの成功とアプリ更新はまだ確認していない。後続変更後はexact headで全gateを実行する。


## 第2段階の最終ソース検証 — 2026-10-23

設計判断: [ADR-0119](../adr/0119-durable-analysis-jobs-and-export-artifacts.md)。第1段階で未解決だった「切断後の結果回収」と「WAVとrender revisionの対応」を、別々のpublic APIとして追加した。以下は後続修正を含む最終ソースでの結果であり、上記第1段階の件数を流用していない。

### 実装と保証の境界

- **Durable analysis jobs**: `start_analysis_job`／`get_analysis_job_status`。project-scoped journal、実ProjectIdによるbinding、owner lease、bounded record、requestと実clamped rangeの整合性、terminal statusの永続化と切断後回収を実装。サービスsnapshot取得不能時はjournalを予約する前に拒否し、nil ProjectIdを捏造しない。保存領域なしは`process_only`。新しいAPI instance・runtime再起動・container pack/open後の回収をテストした。
- **Persistedとliveの区別**: 回収は`persisted_record`／`not_reverified`と表示する。記録はowner-controlledなローカル保存物で、改ざん耐性のある測定証明ではない。古いrevisionの解析を、編集後の現在revisionの新規測定とみなさない。
- **Export provenance**: job/request ID、render revision、project ID、selected/rendered range、tail、project/output sample rate、bits、scope、degraded/readiness、file長とBLAKE3を保存。staged closed fileをhashしてから出力をpublishし、job固有のimmutable manifestを永続化した後に完了を返す。`get_export_status`はoptional `request_id` fenceを持つ。`get_export_artifact`で同じprojectのmanifestと実ファイルを再検証できる。
- **保存失敗と他writer**: 失敗時に元音声を復元する。他writerの観測済み置換を消さず、rollback不能なら元音声backupを残してrecovery ID付きで失敗を通知する。256出力／1 MiB metadataの上限はwriterとreader両方へ適用。通常cleanupまたは意図的なbackup保持を確定した後でexport-activeを解除し、terminal callbackを一度だけ送る。
- **制作手順への接続**: evaluation/deliveryのstage guidanceに、切断後のjob回収、measurement revision確認、書き出しmanifest確認、残る最終WAV検証を追加した。常駐root guidanceへ長い手順を追加してcontext上限を緩和する方法は取っていない。

### 最終gate

| コマンド／経路 | 実行結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo build --workspace --bins` | 成功。古いruntime binaryを使わず再build |
| `cargo test --workspace` | 1873 passed、0 failed、21 ignored（doc-test込み。ignoredは成功に含めない） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cd apps/desktop && npm test` | Vitest 95 files／938 tests、追加Node 24 tests成功 |
| `cd apps/desktop && npm run build` | 成功。既存のchunk-size／dynamic-import warningは残る |
| 全Chromium Playwright | 122 passed、0 failed。provenance fixture 1280/1920pxを含む |
| 実MCP stdio catalog／authorized adoption | 1 passed。実runtime binary再build後に成功 |
| public durable-job contract | workspace内の13 tests成功。初期snapshot失敗、後続disconnect、stable container再openと別work rootへのpack/openを含む |
| separate-process CLI durable/export acceptance | 成功。生成fixture、provider呼出しなし。異なるruntime PIDで回収 |
| `python3 -m unittest discover -s scripts -p 'test_ci*.py'` | 7 tests成功 |
| 独立再レビュー | durable／export／browserとterminal-cleanup差分がpassed。残るblocking security／logic指摘0。静的レビューと親側実行を区別 |
| 最終source照合 | backend／production guidanceの試験前後SHA-256が一致（`source_unchanged: true`） |

実CLI acceptanceでは、解析revision 1を接続断後・runtime再起動後に回収した後、編集後revision 2のWAVを44.1 kHzへ書き出した（projectは48 kHz）。manifestのrender revisionと音声digestを照合でき、生成WAVの1 byteを変更すると回収が拒否されることを確認した。これは最終WAVを聴取・再測定した証拠ではなく、返却値の`audio_quality_verified`と`current_project_revision_verified`はともにfalseのまま維持した。

### RED→GREENとレビューでの修正

- 独立レビューはproject identity／owner lease／journal bound／cross-platform persistence、同一pathへの再export／immutable manifest／terminal callback順序の不足を検出した。修正後のコードを別のread-only reviewerへ渡して再検証し、テストは親が通常SSHで実行した。workerのexit 0だけで成功扱いしていない。
- MCP stdioの初回catalog失敗は古い`float-desktop`を起動していた。`cargo test -p float-tools`だけではこの実行ファイルを更新しないため、全binを再buildしてから実transportを再実行した。
- 共通render capで切り詰めた実rangeを要求rangeと同一視して拒否する不具合、binding失敗時のnil ProjectId、rollback IO失敗によるbackup喪失、writer/readerの上限非対称を回帰テストで修正した。
- 最終全体gateで、stem cancellationと後続plugin失敗の2件がcleanup時点のassertionに失敗した。guardを外側へ移した変更によってdoneがcleanupより先になっていたため、通常cleanup／回復用backup保持を確定してからdoneを送る制御フローへ直した。assertionを緩めず、全float-engineと最終workspaceを再実行して成功した。
- 最初のbrowser全体は113成功／9失敗だった。クリーンな`8ab20f7` detached worktreeでも同じ9件を再現した。除去されたtoolbar／旧panel geometry等のstale期待値を現仕様に整えた一方、Home/Endは実装不具合として修正。高さ0のoverlay scrollbarでnative scrollLeftを書いても移動しないため、sample-domainのviewを更新する。End>0／Home==0のassertionを保持し、該当testを3回反復後、全122件を通した。
- 初回CI Agent Acceptanceの失敗ログも同じ9件の旧browser期待値だった。Miriは別問題で、stable overrideの影響を避けて`cargo +nightly-2026-06-11 miri ...`を明示した。`8ab20f7`のGitHub Miri成功とstdlib選択回帰を確認済み。第2段階push後のexact-head CIは、そのPR checksで別に確認する。

### 証拠と残るdelivery gate

- ignoredの`tmp/nox-audit-0118/release-check-gates-summary.json`と`release-check-*.log`に最終全体gateとsource digestを保存。
- `tmp/nox-audit-0118/e2e-release-check-4c4cf6e2/report.json`にseparate-process CLI結果。fixture以外の音声・projectは変更していない。
- `final-frontend-summary.json`、`final-frontend-unit.log`、`final-frontend-build.log`、`final-browser-all.log`、`final-ci-python.log`にfrontendとCI選択の実行結果。
- ignoredの`docs/ai/handoffs/0118/*verified-review.json`と`export-terminal-cleanup-review.json`にread-only再レビュー。private実行ログや認証tokenを追跡対象へ転記しない。
- **配布は別gate**: このローカル検証をもってPRをReady/mergeやインストール済みアプリ更新済みとはしない。bundleの生成・codesign・同梱binaryによるacceptance、remote CIのexact headを別に確認する。
- **引き続き未検証**: Ozoneのlive AU discovery/state roundtrip、実providerでの長時間楽曲制作、最終WAVの聴取と音質評価。Apple AUやsynthetic fixtureの成功から代用推論しない。

### 配布候補bundleの実行確認（インストールは未実施）

`cd apps/desktop && APPLE_SIGNING_IDENTITY=- npm run bundle -- --bundles app`で、`target/release/bundle/macos/Float DAW.app`を生成した。source fingerprintはbuild前後で一致。Apple ad-hoc署名で、notarization済みという意味ではない。`codesign --verify --deep --strict`は実行前・実行後とも成功した。

- 同梱scannerの`--capabilities`は`vst3_sdk_bridge: true`。stubを許可する例外は使っていない。
- 同梱`floatctl`と`float-desktop`を実際に起動し、接続断後の解析回収・別PIDでのruntime再起動・manifest回収・1 byte改変拒否を再検証して成功。
- 同じ同梱runtimeで既存`agent_accept.sh`も成功。48 kHz／2ch、48896 frames、peak 0.5、dropped 0、non-finite 0、discontinuities 0。fixture音声の生成・分析のみ既存debug `float-audio-lab`をtest driverとして使用し、アプリに同梱したとは主張しない。
- bundle内全通常fileのSHA-256は試験前後で一致。結果は`tmp/nox-audit-0118/release-candidate-verification.json`、対応する`release-candidate-*.log`と生成fixtureに保存。
- **インストール済みアプリは未変更、Draftは維持**。remote CIとインストール判断は別であり、このcandidate検証をOzoneや実楽曲の音質確認の代用にしない。

### Ozoneの追加診断と境界

`iZOzone10MaximizerAUHook.component` 10.4.0はx86_64／arm64、iZotope Developer IDの署名・stapled notarization情報を持つ。Ozone 11 11.3.0も存在する。一方、nativeとRosettaの`auval -a`にOzoneが出ず、正確な`aufx ZOZM iZtp`を指定した`auval -v`は`didn't find the component`でexit 2だった。

AudioComponentCacheには同じversionの過去のvalidation PASS記録があったが、今回のlive discovery／state roundtripの成功ではない。strict署名検証はMaximizerのbundle rootにあるFinder metadata等を理由に失敗した。これはライセンス不正や製品破損の証明ではなく、勝手にbundleやcacheを削除・再署名しない。

同じuserのGUI contextへの`launchctl asuser`はOperation not permitted、一時LaunchAgentのbootstrapはexit 5で拒否された。対象jobが残っていないことをreadbackで確認した。rootへの昇格、cache reset、ベンダー再インストール、認証やライセンス変更はしていない。現在のSSH経路ではOzone実機gateは未検証のままである。
