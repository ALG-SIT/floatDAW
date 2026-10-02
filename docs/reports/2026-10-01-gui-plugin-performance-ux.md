# GUIでのAU/VST3制作：パフォーマンス・UX監査と修正

提案の検証で変更のない外部プラグインを再ロードする問題と、GUIの同期処理がasync executorを占有する問題を修正した。ミキサーのインサート操作、汎用エディターの検索・ページ表示、独立した開発用アプリ識別も追加した。

本書は、`b573aa3`を起点に行った10月1日の監査結果である。その後の保存・Undo、実機停止、非同期の状態取得、最終品質ゲートは[10月2日の監査](2026-10-02-gui-production-audit.md)を参照する。以下の測定値は当日の条件に限定し、最新ビルドの結果とは区別する。

候補の調査にはGemini、Muse、Lunaを使用し、Coordinatorが実コードと実行結果を照合して採否を判断した。

## 問題一覧

「修正」はコードと回帰検証があるもの。「緩和」は問題を完全には取り除かない対策。「残存」は再現した条件または確認済みの制約。推測を実測済み不具合として数えない。

| ID | 重要度 | 問題と制作への影響 | 対応 |
|---|---|---|---|
| G01 | High | 提案の検証が変更のないAU/VST3まで再ロードし、サンプル読込・子プロセス・メモリー負荷を増やす | 修正：外部プラグインだけを安全に再利用。提案はcommitしない。Service-levelテストで同じprocessorを確認 |
| G02 | High | GUI async commandが同期Service応答をexecutor上で待つ。プラグイン読込中に保存・編集・状態取得までexecutorを占有 | 修正：19コマンドをblocking workerへ移す。遅い応答中にもasync timerが進むテストと配線gate |
| G03 | High | 直接起動した開発用GUI・helperがCodexのアプリ識別を継承し、Dockに大量のGPTアイコン | 修正経路追加：`npm run gui:launch` が専用main/helper bundleを生成。helperのLSUIElementと独立identifierを検証。raw起動自体のOS識別は未変更 |
| G04 | High | 開発用host探索が生成済みのprofile bundleを選ばずraw hostへ進む | 修正：同じprofile・同じソースのbundleだけ優先。署名前ソースのSHA-256をplistへ記録し署名後の変更と区別 |
| G05 | High | 毎回のeditor pollで巨大なパラメーター一覧を構築・転送・再描画 | 修正：revision＋graph generationが不変ならnull。runtime retryでmetadataが変わる場合も失効する |
| G06 | Medium | メーター取得の存在確認で全パラメーター表示情報を再構築 | 修正：instance-scoped軽量Service問い合わせを使用 |
| G07 | Medium | 汎用windowの生存監視が500msごとに全metadataを再構築 | 修正：同じ軽量存在確認を使用 |
| G08 | Medium | native supervisorが編集のない時にも全metadataを再構築 | 修正：revisionを確認し変更時だけ詳細を取得。processor交換の監視は継続 |
| G09 | High | 初回の一時的なIPC失敗を「プラグインが削除された」と表示し、再試行手段がない | 修正：読込失敗・instance消滅を分離し自動再試行とRetryを表示 |
| G10 | Medium | ミキサーにインサートがなく、音源・エフェクト確認のためDeviceタブへ往復 | 修正：各チャンネルにインサート一覧を追加 |
| G11 | Medium | ミキサーから個々のプラグインをA/Bできない | 修正：CommandBus経由のbypass切替を追加 |
| G12 | Medium | ミキサーからエディターを開けず、ロード待ちも分からない | 修正：直接起動と待機表示。キーボードで操作できるbuttonを使用 |
| G13 | Medium | ミキサーの外部プラグイン障害がインサート単位で分からない | 修正：unavailable/crashed等のhealth警告を表示 |
| G14 | Medium | 汎用エディターで多数のパラメーターから目的のcontrolを探しにくい | 修正：名前・IDの検索、件数、該当なし表示 |
| G15 | Medium | 数千パラメーターをすべてDOMへ出し、初期表示・再描画が重い | 修正：48個単位のページ表示。検索は全パラメーターを対象。2,000項目fixtureで検証 |
| G16 | Medium | Hz/ms/dB等が一律の桁数・stepで表示され、編集しにくい | 修正：明示された単位に応じたstep/format。整数の端点だけで離散値と推測しない |
| G17 | Medium | 内蔵汎用controlがdrag中に試聴できず、release時にだけ音が変わる | 修正：既存preview APIを25ms単位にまとめ、取消時に戻す。外部プラグインpreviewはbackendが拒否するため対応済みとはしない |
| G18 | Medium | native editorをclose直後にopenすると古いclosing sessionが残り再試行を要求 | 修正：closeは旧gestureのrollbackをjoinし、sessionを片付けてから完了。registry lockを保持してjoinしない |
| G19 | Medium | native viewが利用可能になっても以前のgeneric windowが残り二重編集になる | 修正：native takeoverでgeneric windowを閉じる。実windowの切替再現は別途必要 |
| G20 | Medium | スキャンがtimeout表示になった後の再試行が単に「実行中」と失敗する | 緩和：旧workerが終わっていないことと待機／再起動を具体的に案内。uncancellableなAU/CLAP scanを増殖させない |
| G21 | Low | 巨大／増大したcatalog cacheの読込がstartupのメモリーを膨らませる | 修正：読込そのものを8MiB＋1byteへ制限し、不正cacheを無視 |
| G22 | Low | catalog lockがpoisonされるとポーリングがpanicし、ほかの操作も永久に失敗 | 修正：再構築可能なcatalogのlock取得を統一して回復 |
| G23 | Low | 未使用のset_enabled APIがdisabled一覧を更新せず、次のscanで指定を失う | 修正：将来の呼び出しに備え同期。現行GUIのバグとは区別 |
| G24 | High | 22台の実プラグイン構成ではbuffer/build条件によってRT deadlineを満たせない | 残存：debug/256で停止中にも処理予算超過を観測。release/1024と同条件で評価する。Availableをdeadline PASSとしない |
| G25 | Medium | 外部generic controlのリアルタイムpreviewが提供されていない | 残存：backendはfalseを返す。無効なpreview要求を送らず、gesture確定時にCommandBusで更新。native vendor editorのgesture経路は別 |
| G26 | Medium | VST3のnormalized値しか得られずHz/dB等のvendor表示値を再現できない | 残存：物理単位を推測しない。明示的にnormalized domainを保持 |
| G27 | Medium | 全Service要求の直列化により、長いstate capture中は同じServiceの編集・queryが待つ | 追加監査で修正：AU/VST captureはbounded non-RT workerへ移しquery/editを解放。CLAP affinityとatomic transport予約、native gesture consumer ack、最新arrangement保存を維持。詳細は2026-10-02追加監査T65–T81。vendor control lockと既存90秒deadlineは残る |

| G28 | High | Cargo GUIがdev frontend URLを参照して白い画面になる | 修正：専用launcherでcustom-protocolを有効にしてfrontendを埋め込む。native WKWebViewで20 tracks/124 clipsの表示を確認 |
| G29 | Medium | floatctlの10秒以上のcapture/録音がidle socket timeout後に停止要求を送れず、録音が継続する | 修正：意図的な待機後はDiscoveryから再接続。mutationの自動再送はしない。切断するmock serverで回帰検証 |

G10–G13は一つのミキサー部品による制作上の異なる支障。G05–G08は呼び出し経路ごとに除去した負荷。項目数を独立したroot cause数として扱わない。

## 設計とレビュー上の修正

CommandBus、all-or-nothing、revision fence、Undoを維持する。RT callbackへlock・allocation・I/Oを追加していない。graph generationはruntimeのcache失効用であり、project schemaを変更しない。`get_plugin_editor_state` の追加引数 `known_revision` / `known_generation` は省略可能。通常は従来どおりobject、不変確認時だけnullを返す。Automation dispatchとMETHODSのparameter descriptionも更新した。

提案は変更のない外部processorだけを共有し、mutableな内蔵DSPは共有しない。外部effectやautomationの変更により採用条件を満たさないprocessorは従来どおり別途構築する。

Workerの「scan timeout後にslotを取り戻す」案は不採用。scan_idで古い結果を捨てても停止不能なworkerの資源は解放できず、繰り返しretryで無制限に増える。bounded rejectionを維持した。また「integer min/max/defaultならchoice」というUI案は0–1の連続パラメーターを0か1に量子化するため不採用。「foreign sliderでpreview APIを呼ぶだけで試聴対応」という報告もbackendのfalse応答と矛盾するため訂正した。

## 開発GUIの起動

```bash
cd apps/desktop
FLOAT_CONFIG_DIR=/absolute/task/config npm run gui:launch -- \
  --project /absolute/project.floatproj --non-interactive --automation \
  --automation-http-port 0 --no-audio
```

releaseのfrontendとRust/sidecarsを構築し、Cargo target/release/gui以下にmain bundleと独立helperを作りad-hoc署名する。10月2日の修正後は、起動ごとのgenerationへ配置する。`--no-build` は検証済みの既存release成果物を再梱包する場合のみ。installed appを更新しない。raw `float-desktop` でGUIを直接起動すると親アプリ識別継承の条件を再現し得る。headlessの公式経路は引き続きfloatctl。

この監査中、raw開発起動でユーザーのDockに大量GPTアイコンを再発させた。所有runtimeをshutdownし、Float本体／host残留0を確認後、Dockを再起動して表示を更新した。固定アプリ・並び順は変更していない。

## 実行証拠と検証

生成物はcommit対象外の `tmp/gui-plugin-audit/` に保存。制作記録ではなくホストの検証条件と結果のみ本書へ記載する。元の制作プロジェクトを直接編集せずコピーを使用した。

- 20 tracks、124 clips、22 foreign instances（Kontakt AU/VST3 15、Vital VST3 3、Raum AU、Solid Bus Comp AU、Ozone EQ VST3、Maximizer AU）。revision 193。initial loadの全foreign health Available。
- 実React UIをfloatuiで接続し、snapshotとquery_stateを照合。`loaded-ui.json` / `loaded-ui.png` / `loaded-console.json`。
- Kontakt AU、Vital VST3のnative open/close RPCは成功。`native-editors.json`。RPC応答を実window表示・キー操作の証拠と同一視しない。
- `query-timing.json` はdebug/256時のCLI end-to-end query。`floatctl`のpretty-print出力サイズはHTTP wireサイズではない。CPU競合を含むためrelease性能の改善率には使わない。
- デバッグruntimeのraw本体はCodexとして認識されCUAでは操作不可だった。独立bundleでnative検証する。Chromiumの実UI表示をWKWebViewのPASSと混同しない。

### 10月1日のローカル検証

- `npm ci`、`npm test`（46 files / 454 Vitest tests＋7 Node tests）、`npm run build` 成功。Viteは既存の大きいbundle/dynamic import警告を出す。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`PATH=training_venv/bin:$PATH cargo test --workspace` 成功。追加のcustom-protocol featureでもClippy成功。Python依存はtraining/requirements.txtを導入。
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` 成功。
- `scripts/agent_accept.sh` 成功（peak 0.5、48,384 frames、discontinuities 0）。`scripts/plugin_degrade_matrix.sh` 全15組合せ成功。
- source SHA stampによるbundle探索8テストと、独立main/helper bundle作成テスト成功。
- native WKWebViewでアレンジと新しいミキサーインサートを表示。Kontakt AUのopenボタン→loading→通常表示を確認。ただしCUAがAccessory helperを取得できず、vendor windowの視覚的確認は未完了。
- `bundled-final-identities.json`：main 1台が `com.floatdaw.desktop.development` / activationPolicy 0、host 22台が `com.floatdaw.plugin-host` / activationPolicy 1（Accessory）。Codexとして登録されたFloatプロセス0。DockのCUA取得はtimeoutとなり、OS metadataとruntime終了後の残留確認を証拠にする。

### release実測条件と結果

同じ20 tracks/22外部instanceのコピー、48kHz、1024 frames、release、GUI＋NullBackend（実オーディオ機器なし）。元プロジェクトを保存・上書きしていない。

- Vital VST3は2,983 parameters。同一buildのCLI各10回、full metadataのminified JSON 385,457 bytes / 往復中央値110.6ms、不変cache応答4 bytes / 10.6ms。pretty print量をwireサイズとして扱わない。これは新APIのfullとcached経路の比較であり、旧buildとの総合性能改善率ではない。
- runtimeの初期captureは10秒idle timeoutで停止要求がBroken pipeとなったため、別接続で停止しG29を追加。測定とbuildが重なった区間を性能PASSに使わない。
- 後続10秒capture（別接続start/stop）：482,304 frames、peak 0.8600、RMS 0.1709、dropped 0、non-finite 0、silent frames 0。callback median約1.60ms、p99約3.10ms、buffer予算21.33ms。xrun counterは前後とも1で、この区間の増加0。セッション全体ではworst 29.45msとxrun 1があり、G24は残す。
- backendがNullなので、CoreAudio実機、256-frame低遅延運用、長時間負荷、全vendor editor操作のPASSは主張しない。音声条件の異なる既存曲renderとのbit-exact比較はしない。

10月1日の検証終了時点では、GitHubへのpush・PR作成・Actions実行は行っていなかった。残存G24–G26と緩和G20は、その時点での制約である。G27は10月2日の追加監査で修正した。

- 最終のidle timeout修正後、`floatctl capture ... --seconds 10` が480,256 frames / dropped 0 / non-finite 0で正常停止。追加Unix切断mockテスト、最終workspace testとworkspace Clippyも成功。最後にruntimeをshutdownし、Float本体とhostの残留0を確認してDock表示を更新。
