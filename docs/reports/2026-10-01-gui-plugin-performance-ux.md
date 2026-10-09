# GUIでのAU/VST3制作：パフォーマンス・UX監査と修正

提案検証で、変更のない外部プラグインまで再ロードしてしまう問題と、GUIの同期処理がasync executorを占有する問題を修正した。ミキサーのインサート操作、汎用エディターの検索とページ表示、独立した開発用のアプリ識別も追加した。

本書は、基準コミット `b573aa3` から行った10月1日の監査結果である。その後の保存・Undo、実機の停止、非同期の状態取得、最終品質ゲートは[10月2日の監査](2026-10-02-gui-production-audit.md)を参照する。以下の測定値は当日の条件に限定し、最新ビルドの結果とは区別する。

候補は調査を経て採否を判断し、各採否は実コードと実行結果で照合した。

## 問題一覧

「修正」はコードと回帰検証があるもの。「緩和」は問題を完全には取り除かない対策。「残存」は再現した条件または確認済みの制約。推測を実測済みの不具合として数えない。

| ID | 重要度 | 問題と制作への影響 | 対応 |
|---|---|---|---|
| G01 | High | 提案の検証が、変更のないAU/VST3まで再ロードし、サンプル読み込み・子プロセス・メモリの負荷を増やす | 修正：外部プラグインだけを安全に再利用。提案は確定（commit）しない。サービス層のテストで同じprocessorを確認 |
| G02 | High | GUIのasyncコマンドが、同期のService応答をexecutor上で待つ。プラグイン読み込み中は、保存・編集・状態取得までexecutorを占有する | 修正：19コマンドをblocking workerへ移した。遅い応答中もasyncのタイマーが進むテストと、配線のゲートを追加 |
| G03 | High | 直接起動した開発用GUIとhelperが、Codexのアプリ識別を継承し、Dockに大量のGPTアイコンが出る | 修正経路を追加：`npm run gui:launch` が専用のmain/helper bundleを生成。helperのLSUIElementと独立identifierを検証。raw起動自体のOS識別は未変更 |
| G04 | High | 開発用hostの探索が、生成済みのprofile bundleを選ばず、raw hostへ進んでしまう | 修正：同じprofileかつ同じソースのbundleだけを優先。署名前ソースのSHA-256をplistに記録し、署名後の変更と区別する |
| G05 | High | 毎回のeditor pollで、巨大なパラメーター一覧を構築・転送・再描画している | 修正：revisionとgraph generationが変わらなければnullを返す。runtimeのretryでmetadataが変わる場合も失効する |
| G06 | Medium | メーター取得の存在確認で、全パラメーターの表示情報を再構築している | 修正：instanceに限定した軽量のService問い合わせを使う |
| G07 | Medium | 汎用windowの生存監視が500msごとに全metadataを再構築している | 修正：同じ軽量の存在確認を使う |
| G08 | Medium | native supervisorが、編集がないときにも全metadataを再構築している | 修正：revisionを確認し、変更時だけ詳細を取得。processor交換の監視は継続 |
| G09 | High | 初回の一時的なIPC失敗を「プラグインが削除された」と表示し、再試行の手段がない | 修正：読み込み失敗とinstanceの消滅を分離し、自動再試行とRetryを表示 |
| G10 | Medium | ミキサーにインサートがなく、音源・エフェクトを確認するためDeviceタブへ往復する必要がある | 修正：各チャンネルにインサート一覧を追加 |
| G11 | Medium | ミキサーから個々のプラグインをA/Bできない | 修正：CommandBus経由のbypass切替を追加 |
| G12 | Medium | ミキサーからエディターを開けず、読み込み待ちも分からない | 修正：直接起動と待機表示を追加。キーボードで操作できるbuttonを使う |
| G13 | Medium | ミキサーで、外部プラグインの障害がインサート単位で分からない | 修正：unavailable/crashedなどのヘルス警告を表示 |
| G14 | Medium | 汎用エディターで、多数のパラメーターから目的のcontrolを探しにくい | 修正：名前とIDの検索、件数、該当なしの表示 |
| G15 | Medium | 数千のパラメーターをすべてDOMに出すため、初期表示と再描画が重い | 修正：48個単位のページ表示。検索は全パラメーターを対象。2,000項目のテスト用素材で検証 |
| G16 | Medium | Hz/ms/dBなどが一律の桁数とstepで表示され、編集しにくい | 修正：明示された単位に応じたstep/formatを使う。整数の端点だけから離散値と推測しない |
| G17 | Medium | 内蔵の汎用controlは、drag中に試聴できず、release時にだけ音が変わる | 修正：既存のpreview APIを25ms単位にまとめて送り、取消時に戻す。外部プラグインのpreviewはbackendが拒否するため、対応済みとはしない |
| G18 | Medium | native editorをclose直後にopenすると、古いclosing sessionが残り、再試行を要求する | 修正：closeは旧gestureのrollbackをjoinし、sessionを片付けてから完了する。registry lockを保持したままjoinはしない |
| G19 | Medium | native viewが利用可能になっても、以前のgeneric windowが残り、二重編集になる | 修正：native takeover時にgeneric windowを閉じる。実windowの切り替えの再現は別途必要 |
| G20 | Medium | スキャンがtimeout表示になった後の再試行が、単に「実行中」と失敗する | 緩和：旧workerが終わっていないことと、待機または再起動を具体的に案内する。キャンセルできないAU/CLAPのscanを増殖させない |
| G21 | Low | 巨大または増大したcatalog cacheの読み込みで、startupのメモリが膨らむ | 修正：読み込みそのものを8MiB＋1byteに制限し、不正なcacheは無視 |
| G22 | Low | catalog lockがpoisonされると、ポーリングがpanicし、ほかの操作も永久に失敗する | 修正：再構築可能なcatalogのlock取得を統一して回復させる |
| G23 | Low | 未使用のset_enabled APIがdisabled一覧を更新せず、次のscanで指定を失う | 修正：将来の呼び出しに備えて同期。現行GUIのバグとは区別する |
| G24 | High | 22台の実プラグイン構成では、buffer/buildの条件によってRTのdeadlineを満たせない | 残存：debug/256で、停止中にも処理予算超過を観測。release/1024と同じ条件で評価する。Availableの状態をdeadlineのPASSとはしない |
| G25 | Medium | 外部の汎用controlのリアルタイムpreviewが提供されていない | 残存：backendはfalseを返す。無効なpreview要求は送らず、gesture確定時にCommandBusで更新する。ネイティブのベンダーエディタのgesture経路は別 |
| G26 | Medium | VST3の正規化値しか得られず、Hz/dBなどのベンダー表示値を再現できない | 残存：物理単位を推測しない。正規化ドメインであることを明示的に保持する |
| G27 | Medium | 全Service要求の直列化により、長いstate captureの間は同じServiceへの編集とqueryが待たされる | 追加監査で修正：AU/VSTのcaptureを上限付きの非RTワーカーへ移し、queryと編集を解放。CLAPのaffinityとatomic transportの予約、native gestureのconsumer ack、最新のarrangement保存は維持。詳細は2026-10-02の追加監査を参照。vendorのcontrol lockと既存の90秒deadlineは残る |
| G28 | High | Cargo GUIがdevのfrontend URLを参照して白い画面になる | 修正：専用launcherでcustom-protocolを有効にし、frontendを埋め込む。native WKWebViewで20トラック/124クリップの表示を確認 |
| G29 | Medium | floatctlの10秒以上のcapture/録音は、idle socket timeoutの後に停止要求を送れず、録音が続く | 修正：意図的な待機の後はDiscoveryから再接続する。mutationの自動再送はしない。切断するmockサーバーで回帰検証 |

G10〜G13は一つのミキサー部品による、制作上の異なる支障である。G05〜G08は、呼び出し経路ごとに除去した負荷である。項目数を独立した根本原因の数として扱わない。

## 設計とレビュー上の修正

CommandBus、all-or-nothing、revision fence、Undoを維持する。RTのコールバックには、lock、アロケーション、I/Oを追加していない。graph generationはruntimeのcache失効用であり、プロジェクトのschemaは変更しない。`get_plugin_editor_state` に追加した引数 `known_revision` / `known_generation` は省略可能である。通常は従来どおりobjectを返し、不変が確認できたときだけnullを返す。Automation dispatchとMETHODSのparameter descriptionも更新した。

提案は、変更のない外部processorだけを共有し、mutableな内蔵DSPは共有しない。外部effectやautomationの変更で採用条件を満たさないprocessorは、従来どおり別途構築する。

ワーカーの「scan timeout後にslotを取り戻す」案は不採用とした。scan_idで古い結果を捨てても、停止できないワーカーの資源は解放できない。繰り返しのretryで無制限に増えるためである。bounded rejectionを維持した。「整数のmin/max/defaultならchoiceにする」というUI案は、0〜1の連続パラメーターを0か1に量子化してしまうため不採用。「foreign sliderでpreview APIを呼ぶだけで試聴に対応できる」という報告も、backendのfalse応答と矛盾するため訂正した。

## 開発GUIの起動

```bash
cd apps/desktop
FLOAT_CONFIG_DIR=/absolute/task/config npm run gui:launch -- \
  --project /absolute/project.floatproj --non-interactive --automation \
  --automation-http-port 0 --no-audio
```

releaseのfrontendとRust/sidecarsを構築し、Cargoの `target/release/gui` 以下に、main bundleと独立したhelperを作り、ad-hoc署名する。10月2日の修正後は、起動ごとのgenerationへ配置する。`--no-build` は、検証済みの既存のrelease成果物を再梱包する場合にのみ使う。インストール済みのappは更新しない。raw の `float-desktop` でGUIを直接起動すると、親アプリの識別を継承する条件が再現しうる。headlessの公式の経路は、引き続きfloatctlである。

この監査の間に、raw開発起動によって、ユーザーのDockに大量のGPTアイコンが再発した。所有するruntimeをshutdownし、Float本体とhostの残留が0であることを確認した後、Dockを再起動して表示を更新した。固定アプリと並び順は変更していない。

## 実行証拠と検証

生成物は、commit対象外の `tmp/gui-plugin-audit/` に保存した。制作記録ではなく、ホストの検証条件と結果だけを本書に記載する。元の制作プロジェクトは直接編集せず、コピーを使った。

- 20トラック、124クリップ、外部instance 22台（Kontakt AU/VST3 15、Vital VST3 3、Raum AU、Solid Bus Comp AU、Ozone EQ VST3、Maximizer AU）。revision 193。初回ロード時、外部プラグイン全台のヘルスは利用可能。
- 実際のReact UIをfloatuiで接続し、snapshotとquery_stateを照合した。`loaded-ui.json` / `loaded-ui.png` / `loaded-console.json`。
- Kontakt AUとVital VST3のnative open/close RPCは成功した。`native-editors.json`。RPCの応答を、実際のwindow表示やキー操作の証拠と同一視しない。
- `query-timing.json` は、debug/256時のCLIのend-to-end queryである。`floatctl` のpretty-print出力サイズはHTTPのwireサイズではない。CPUの競合を含むため、release性能の改善率には使わない。
- デバッグruntimeの生の本体は、Codexとして認識され、CUAでは操作できなかった。独立bundleでnativeの検証を行った。Chromiumの実UI表示を、WKWebViewのPASSと混同しない。

### 10月1日のローカル検証

- `npm ci`、`npm test`（46ファイル / 454 Vitestテストと7 Nodeテスト）、`npm run build` は成功。Viteは既存の大きなbundleとdynamic importの警告を出す。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`PATH=training_venv/bin:$PATH cargo test --workspace` は成功。追加のcustom-protocol featureでもClippyは成功。Python依存は `training/requirements.txt` から導入した。
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` は成功。
- `scripts/agent_accept.sh` は成功（peak 0.5、48,384フレーム、不連続0）。`scripts/plugin_degrade_matrix.sh` は全15組み合わせで成功。
- source SHAのスタンプによるbundle探索の8テストと、独立したmain/helper bundleの作成テストが成功。
- native WKWebViewで、アレンジと新しいミキサーのインサートを表示した。Kontakt AUのopenボタン → loading → 通常表示を確認。ただし、CUAはAccessory helperを取得できず、vendor windowの視覚的な確認は未完了。
- `bundled-final-identities.json`：mainが1台、`com.floatdaw.desktop.development`、activationPolicy 0。hostが22台、`com.floatdaw.plugin-host`、activationPolicy 1（Accessory）。Codexとして登録されたFloatプロセスは0。DockのCUA取得はtimeoutしたため、OSのmetadataと、runtime終了後の残留確認を証拠とした。

### release実測条件と結果

同じ20トラック・外部instance 22台のコピー、48 kHz、1024フレーム、release、GUI＋NullBackend（実オーディオ機器なし）。元のプロジェクトは保存・上書きしていない。

- Vital VST3のパラメーターは2,983件。同一buildのCLIを各10回実行した。full metadataのminified JSONは385,457 bytes、往復の中央値は110.6 ms。不変cacheの応答は4 bytes、10.6 ms。pretty printの量はwireサイズとして扱わない。これは新APIのfullとcachedの経路の比較であり、旧buildとの総合的な性能改善率ではない。
- runtimeの初期captureは、10秒のidle timeoutで停止要求がBroken pipeになった。そのため、別の接続で停止し、G29を追加した。測定とbuildが重なった区間は、性能のPASSに使わない。
- 後続の10秒capture（別接続でstart/stop）：482,304フレーム、ピーク 0.8600、RMS 0.1709、欠落0、非有限値0、無音フレーム0。コールバックの中央値は約1.60 ms、p99は約3.10 ms、バッファ予算は21.33 ms。xrunのカウンターは前後とも1で、この区間の増加は0。セッション全体では、最悪29.45 msとxrun 1があり、G24は残す。
- backendがNullのため、CoreAudioの実機、256フレームの低遅延運用、長時間の負荷、全ベンダーエディタの操作のPASSは主張しない。音声条件の異なる既存曲のrenderとのbit-exact比較もしない。

10月1日の検証終了時点では、GitHubへのpush、PR作成、Actionsの実行は行っていなかった。残存のG24〜G26と、緩和のG20は、その時点での制約である。G27は10月2日の追加監査で修正した。

- 最終のidle timeout修正後、`floatctl capture ... --seconds 10` は480,256フレーム、欠落0、非有限値0で正常に停止した。追加のUnix切断mockテスト、最終のworkspace testとworkspace Clippyも成功した。最後にruntimeをshutdownし、Float本体とhostの残留が0であることを確認して、Dockの表示を更新した。
