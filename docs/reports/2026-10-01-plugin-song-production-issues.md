# AU/VST3 楽曲制作で判明した問題点（Phase 0094, 2026-10-01）

## 目的と状況
夢色ワンダーの構成（約10回の転調、BPM 76〜208、4/4・3/4・6/8・7/4）をモデルに、アコースティック楽器でジャンルを次々に切り替えるオリジナル曲「万華鏡キャラバン」（16区間、約3分08秒）を制作した。Kontakt 8 を AU 8台・VST3 7台の計15台使い、AU/VST3連携の問題を洗い出した。

**成果物（クリック指摘後に差し替え）**
- Kontakt 8 の AU 8台・VST3 7台、15音源を保持した原曲。17トラック（ルームバス・マスターを含む）にEQ、コンプレッサー、センドリバーブ、マスターリミッターを適用した。
- `artifacts/song0094/万華鏡キャラバン.floatproj`：schema 10の完成プロジェクト。元のschema 9制作データは変更していない。
- `artifacts/song0094/万華鏡キャラバン_v2.wav`：48 kHz・24 bit・stereo、193.813秒。子ホスト完了を待つオフラインレンダからDSPを追加せず24 bitへ変換。
- 前回納品したRT版はブロック境界の不連続があり、完成マスターとしての判定を撤回する。旧波形は`万華鏡キャラバン_RTマスター.wav`に保持した。元の`万華鏡キャラバン.wav` / `.mp3`もv2で上書きした。F節に記録した。
- `artifacts/song0094/万華鏡キャラバン_v2.mp3`：v2マスターから作成した試聴用。
- 実音声の数値検証は完了。人間による聴取評価は未実施。

作業ブランチ: `claude/plugin-song-production-0094`。生成した曲・検証ログはGit対象外。
Lunaサブエージェントおよび`agy --model gemini-3.7-flash-high`のWorkerで修正・検証を分担し、統合した。

## A. 修正済み（コード変更あり、要レビュー）
| # | 問題 | 原因 | 修正 |
|---|---|---|---|
| 1 | Kontakt 8 AU が `unavailable` になる。理由の表示もない | 子プロセスの起動タイムアウトが2秒。Kontaktのコールドオープンは3.9秒かかる | `SANDBOX_STARTUP_TIMEOUT` を30秒に延長 |
| 2 | AU の状態復元が毎回失敗し、再読込後に unavailable になる | 子のメインスレッドがワーカーを同期待ちする間、Kontaktがメインキューへ投げる処理と相互待ち（デッドロック）になる | 待機中もメインRunLoopを回す（`worker_request_pumping`） |
| 3 | Kontakt 8 VST3 が初期化で拒否される | 出力バスを16超宣言するプラグインを一律拒否していた | 先頭16バスだけをホストし、`setBusArrangements` には全バスを記述 |
| 4 | ネイティブエディタを開くと子プロセスがkillされる | `editor_open` の応答待ちが750msで、超過すると子をkillする | エディタ系コマンドに長いタイムアウトを設定 |
| 5 | **AUエディタが開かない（子が即死）** | AUv2 Cocoa UI の規約（ファクトリを `init` → `uiViewForAudioUnit:withSize:`）ではなく、存在しない `initWithAudioUnit:` を呼んでいた。CocoaUI情報も固定長構造体で受けていた | 規約どおりの呼び出しに変更し、可変長で受ける。`@try` で例外を保護 |
| 6 | **VST3で音色をロードすると処理スレッドが永久停止する** | 内部の一時停止フラグ（bit4/5）が、VST3 `restartComponent` の `kParamTitlesChanged`/`kMidiCCAssignmentChanged` と同じ共有変数・同じビットだった | 内部フラグを bit30/31 へ移し、プラグイン側の値を 0xffff でマスク。コンパイル時assertを追加 |
| 7 | 状態復元時に Kontakt のログ行を「応答」として読む（VST3） | AU側だけ行っていた stdout 分離が VST3 側に無かった | VST3 子にも stdout 分離を適用 |
| 8 | 子の終了時に NI Qt が SIGSEGV を起こす、または `deInit` で永久待ちして孤児化する | 終了時にプラグインの静的デストラクタを実行していた | ホストループ終了後は `_exit` する（`exit_plugin_child`） |
| 9 | ロード中の0.5秒の停止を「クラッシュ」と判定する | ハートビートの期限と死亡判定が同一だった | 短い停止はバイパス扱いとし、90秒超の停止だけをハング扱いにする（テストで設定可能） |
| 10 | **1台の不調でプロジェクト全体の保存が不可能になる**（データ損失につながる） | 状態取得の失敗で保存全体を中止していた | 不健全なインスタンスはスキップし、最後に保存された状態を保持する |

## B. 制作で追加発見した問題（修正と検証状況は後記）
| # | 問題 |
|---|---|
| 21 | **リアルタイム再生でトランスポートが壁時計より遅れる**（90秒の再生で68秒しか進まない）。RTスレッドの稼働率は約11%で過負荷ではない。当初はRTの早期returnを疑ったが、追加実測で自動保存中の停止・全音源再ロードが主因と判明した。遅れ分の音はキャプチャに含まれるため、バウンスが譜面とずれる。xrunは0件と報告される |
| 22 | **オフラインレンダ（`render_preview`・書き出し）が毎回グラフを新規コンパイルし、全Kontaktを新しいプロセスで再起動する**。サンプル読み込み前にレンダが走るため、`plugin_bypassed_unhealthy` や無音（Violin、Trumpet）になる。重いサンプル音源では書き出しが事実上使えない |
| 23 | 「Retry」を押すと、壊れた1台ではなく全プラグインを再生成する。旧世代の子プロセスも残る（28プロセスまで増加） |
| 24 | 自動化RPCからネイティブエディタを開けない（GUIモードでも「desktop shell が必要」） |
| 25 | ネイティブエディタの失敗が無言で汎用パラメータ画面へフォールバックする |
| 26 | VST3エディタの窓が小さく開き、窓をリサイズしてもプラグインのビューが追従しない |
| 27 | AUエディタの窓が閉じられない（閉じるボタンもCmd+Wも無反応） |
| 28 | エディタ窓がDAW本体の背面に隠れる（別プロセスの窓で前面が維持されない） |
| 29 | プラグインのヘルスに失敗理由が出ない（`unavailable` だけ表示）。コンパイル警告は `render_preview` 経由でしか見えない |
| 30 | デバイスカードの表示名がVST3のパスや `aumu:NiK8:-NI-` のまま。パラメータ名が `#000 (uuid…)` |
| 31 | MIDIにProgram Changeとノート単位のチャンネルが無い。GM音源やKontaktマルチティンバーを使えない |
| 32 | AU（HostCallbacks）・VST3（ProcessContext）ともにテンポ、拍、位置、拍子を渡していない。`kPlaying` は常時立っている。テンポ同期機能（Session Guitarist のパターン、同期ディレイ、アルペジエータ）が曲のテンポに追従しない |
| 33 | プロジェクト読込時に全プラグインを直列に起動するため、15台では起動に数分かかる |
| 34 | 外部ボリューム上のプロジェクトで、起動がTCCアクセス許可待ちのまま無言で停止する（スピナーのみ）。ad-hoc署名の再ビルドごとに許可が再要求される。サイドカーだけ差し替えると、全プラグインが理由表示なしで unavailable になる |
| 35 | ヘッドレスのNullBackendでは、`set_app_settings` でバッファサイズを変更できない |
| 36 | `--non-interactive` でもGUIの開始ダイアログが表示される。窓サイズも記憶されない |
| 37 | クリップ削除に `confirm_destructive` が必須。自動化から一括書き換えする場合に二段階の手順が要る（設計どおりだが、ドキュメントに明記が必要） |

## C. 統合検証

### 実デバイス・プラグイン

- CPAL：project 48 kHz、実デバイス96 kHz、buffer 512、resampling有効、17トラック・15 Kontakt。
- 壁時計70/80/90/150/193秒に対し、曲位置70.005/79.995/89.749/149.744/192.731秒。90秒以降の差は約0.26秒で増大せず、旧版の自動保存による11〜13秒の停止を再現しなかった。
- 80秒地点で明示保存：0.192秒、再生継続、子15台のまま。state RPCは0.176〜0.244秒。
- キャプチャ9,300,992 frames、dropped 0、non-finite 0、xrun 0。peak 0.870964、RMS 0.174316、integrated -16.831 LUFS、true peak -1.201 dBTP。clip検出なし。一般的な隣接サンプル差分検出は打楽器の過渡音も数えるため、click-freeとは断定しない。
- 終了10.6ms、子ホスト0台。旧測定の数値記録：`artifacts/song0094/final-rt-analysis.json`。元のRT validation JSONは追加検証時のファイル名衝突で保持できず、旧音声は24 bit版`万華鏡キャラバン_RTマスター.wav`に保持した。
- 最新オフライン全曲：193.813秒、-16.748 LUFS、-1.201 dBTP。全16区間のクロマ一致度平均は0.5以上。数値は譜面との一致の補助であり、各音源の聴取評価の代わりにはならない。
- 同じnative projectのrange previewを3回実行：15.72秒、0.344秒、0.297秒。RT 15台＋offline 15台の計30台を維持し、2/3回目のPID集合が一致。PCM結果のキャッシュではなく音源プロセスを再利用。証拠：`tmp/song0094/native-render-reuse.json`。
- Debug hostのKontakt AU/VST3 native editor実機テスト：content寸法、Accessory policy、open/close、shutdown合格。Cmd+W・前面化のnative操作全体は未確認。

### 自動品質ゲート

- `npm ci`、`npm run build`、`npm test`：合格。frontend 45 files / 435 tests。ビルドのchunk-size / dynamic-import警告は残る。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`：合格。
- `RUST_TEST_THREADS=1 PATH=training_venv/bin:$PATH PYTHON=training_venv/bin/python cargo test --workspace`：合格。
- 通常並列のworkspace testは、高負荷中の`track_param_commits_keep_playing_callbacks_continuous`でxrun 2を検出して失敗。discontinuities 0 / graph swaps 0だったが成功扱いにせず、直列実行結果と区別する。
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`：合格。
- `scripts/agent_accept.sh --bin-dir target/debug`、`scripts/plugin_degrade_matrix.sh --bin-dir target/debug`：合格。前者peak 0.5、48,384 frames、discontinuities 0、正常終了。
- `npm run e2e:build && npm run e2e`：native WKWebView、2 spec / 6 tests合格（AddTrackとevent loss/resync）。E2E終了後の残留host/appなし。
- Chromiumの実UIはrevision 85、17トラック、停止位置0をbackendと照合。画像：`artifacts/song0094/final-ui.png`。初回snapshotは初期化前だったため、ロード完了後に取り直した。
- プレビュー検証後もruntimeをshutdownし、`ps`で`float-plugin-host`と`float-desktop`の残留0を確認。
- DIAG0094出力と一時診断テストを除去した。

## D. 残る制約

- #34：長時間起動の案内・reason表示と一体署名の検証を追加したが、TCC待ちの根本原因とDeveloper署名bundleの起動は未解決。hostを無効な引数だけで起動してもexit 137で、09:06:42のAMFIログにsignature trust failure / Broken signature with Team ID fatalを確認。プラグイン初期化前のOS署名拒否であり、entitlementsを広げても解決しない。codesignの静的検証成功だけでは配布可能とは判定できない。ad-hoc一体bundleも静的署名検証は成功したが、fresh helperはdyld起動中のGatekeeper評価で停止し、`spctl --assess`はrejected。helperのhardened-runtime flagを外してouter appを再sealする比較でも40秒以上停止した。通常のLaunchServices起動はexit 0だがready/runtime応答を確認できず、OS許可ダイアログも取得できなかった。起動成功とは扱わず、検証用app/hostは終了した。既存`/Applications`のappは差し替えていない。
- Cmd+W/前面化の実UI操作、ユーザーによる試聴は未実施。headless・Chromium・native protocolの検証と区別する。
- GitHub Actionsは未確認。PRは未作成。ローカルゲートの成功とremote CIを区別する。
- 現sandbox ABIはcycling flagのみ。cycle範囲と内蔵音源のProgram Change対応は含まない。
- 再生中にベンダーエディターで変更した音色の取得は延期するため、停止して保存する。

## E. 追加調査と修正（2026-10-01）

### 保存・再生・プロセス寿命（#21・#23）

同じ15台構成を実オーディオデバイスのCPALで再生し、壁時計・曲位置・子プロセス数を同時記録した。
70.271秒では曲位置70.013秒・15子プロセスだったが、80秒地点のstate RPCに11.371秒を要し、
91.439秒時点の曲位置は72.973秒・30子プロセスになった。最終値は壁時計91.735秒、
曲位置73.488秒、xrun 0だった。約80秒ごとの自動保存が再生を止め、15台の状態を取得し、
通常のpreset-load Batchとして適用するため全台を再生成していた。`0 xruns`だけでは正常再生を判定できない。
証拠: `tmp/song0094/transport-cpal-baseline.json`、`transport-cpal-tail.json`。

取得済みのlive stateはCommandBusで保存状態へコミットし、同じstateを再び実音源へロードしない。
再生中の自動保存と保存は、最後に保存済みのプラグインblobを保持して譜面・ミキサーを保存する。
**ベンダーのエディター内で音色を変更した場合は、停止して保存する。** 停止中の明示保存で最新音色を取得する。
Retryは対象instance IDを受け取り、健全な音源を保持する。指定なしは不健全な音源だけを再起動する。
Service側で100msごとにretired graphを回収し、次の編集操作がなくても旧世代を解放する。

Dockの大量の`exec`表示は、子ホストを通常のmacOSアプリとして登録していた問題も重なっていた。
ベンダー初期化前からAccessory activation policyを設定し、ロード後・エディター表示中も維持する。
親が失われた子も終了する。孤児化していた既知のbuiltinテストホスト2台はPIDを確認して終了した。

### オフラインと初回ロード（#22・#33）

RTとは独立した音源poolを再利用する。同一project/media/block条件で音源を使い回し、
各レンダではgraph-localなFIFOとstagingを再構築して前回の音声を混入させず、
レンダ開始時にDSP・MIDI・音源の処理履歴をresetする。レンダ済みPCMの使い回しではない。
初回ロードは最大4台並列で起動し、状態・パラメータ適用順序は元のtrack順を維持する。
ハートビートの正常値だけでKontaktのサンプル準備完了を断定しない。実音声の検証を別途必要とする。

### ネイティブエディターとUI（#24〜#30・#36）

GUIのautomation RPCにもAppHandleを渡し、UIと同じopen/close経路を使う。
失敗は通知し、汎用画面にはfallbackであることを表示する。子窓はCmd+Wに対応し、
resizeはプラグインのビューへ伝える。窓寸法はタイトルバー込みframeではなくcontent寸法で扱う。
Kontakt AU/VST3の実機テストで、初期content寸法の一致、Accessory policy、open/close、shutdownを確認した。
前面化やキーボード操作のユーザー体験は、このprotocolテストだけでは完全には証明しない。

Healthに秘密情報・stderr・内部パスを含まないreason codeを表示する。
デバイス名はcatalogの製品名を使い、取得できない場合はパスを短縮する。
`--non-interactive`の実起動フラグをReactへ渡して開始画面を省略し、窓サイズはlogical座標で保存する。

### MIDIとホスト時計（#31・#32）

Note/MidiEventのchannelは0〜15、Program Changeは0〜127。録音、編集、保存、外部音源への送信、
seek時のchannel別chaseで保持する。schema 10へ更新し、schema 9以前の対応ファイルはchannel 0として移行する。
古いアプリでschema 10を開くことはできないため、元の制作プロジェクトは別途保存している。
AU HostCallbacksとVST3 ProcessContextへ、canonical TempoMap/MeterMap由来のテンポ・拍・小節・拍子・
sample位置・playing状態を渡す。AU callback contextとsandbox transport slotはbounded atomic snapshotで扱う。
現ABIはcycling flagのみでcycle範囲を持たない。内蔵音源は従来どおりchannel非区別でProgram Changeは未対応。

### 起動・設定・操作手順（#34・#35・#37）

#34は15秒を超える起動に、外部ドライブ許可ダイアログや大きな音源ロードを確認する案内を追加した。
TCC待ちの検出・自動許可ではない。実際の停止syscallは未特定。インストール済みappはad-hoc署名で、
designated requirementがcdhash依存だった。再ビルドでコードidentityが変わり、再許可の原因になりうる。
サイドカー単体の差替えはappの署名sealを壊す。配布ではappとsidecarを一体で署名・検証する必要がある。

#35は再現しなかった。`set_app_settings`に`apply_audio: true`を指定すると、NullBackendとCPALの両方で
actual buffer sizeを変更できた。省略は設定保存のみという既存契約であり、操作ガイドを補足した。
#37は権限境界を維持し、`confirm_destructive {batch, approve:true}`で直接、最大64件のall-or-nothing Batchを
承認・適用できることを文書化した。先に拒否させるリクエストは不要。

設計: `docs/adr/0094-plugin-production-lifecycle.md`。

### 成果物と検証ログ

曲の完成マスターとプロジェクトは冒頭のパスに保存した。実行条件・数値はC節、未確認事項はD節に記載した。

## F. ユーザーのクリック・途切れ指摘後の再検証

旧RTマスターには不自然なブロック境界不連続があった。256サンプルの同一位相（frame mod 256 = 112）に
隣接差分0.2超が159件集中した。他位相の平均は約17件。32.626333秒のLは-0.8449から+0.0432へ、
次の256フレーム境界32.631667秒で-0.1899から-0.8326へ急変する。34.935667秒にも
+0.6476から-0.1589への断絶がある。`xrun 0`とcapture `dropped 0`は、この問題を検出していなかった。
前回の「打楽器の過渡音と区別できない」という評価だけで完成マスターとした判断は不十分だった。

source監査では、子workerが最新input sequenceのみを処理して中間sequenceをskipする場合、親側の
`output_sequence >= expected`だけではexpected slotが生成済みと保証できず、古いring slotを読めることが判明。
ブロックごとの生成sequence確認と、読み取り前後のtag検査・bounded atomic orderingを実装した。
未生成slotに旧波形が残っていてglobal sequenceが進んでいるケースを実RT bus reader経由で回帰テストし、
ready=false / underrun加算 / zero出力を確認。読み取り中のslot再利用もテストした。
device xrunとは別のsandbox lifetime underrun数をhealth APIへ追加し、測定区間の差分を取れるようにした。
古いsidecarはtagをpublishしないためwet出力を拒否する。appとhelperは同一buildで更新する。
修正後のworkspace Clippy/test、Miri、frontend build/testも合格。実機RTの再録音は後記。

v2ではRTのスケジューリング期限に依存するcaptureを納品に用いず、子の出力完了を待つオフラインレンダを採用した。
旧RTに存在した曲途中の0.4〜0.6秒の低音量区間は、同じ診断条件のv2では検出されず、終端の残響のみ。
v2は9,303,009 frames、-16.748 LUFS、true peak -1.201 dBTP、clipping / non-finite 0。
256サンプルの同一位相への不連続の集中もない。打楽器を含む一般的な差分検出8858件を「クリックなし」の証明とはしない。
人間による聴取評価は未実施。解析：`tmp/song0094/click-investigation.txt`、`click_zoom.py`、
`artifacts/song0094/v2-analysis.json`。

### 修正後の実デバイス確認

release再ビルド後、同じ15 Kontakt・CPAL 96 kHz→project 48 kHz・buffer 512で冒頭46秒を再キャプチャした。
2,208,000 frames、capture dropped 0 / non-finite 0 / device xrun 0、15台全てsandbox underrun差分0。
10/20/35/45秒の各checkpointでもunderrun 0を維持し、停止・shutdown後の子0台、shutdown 10.0ms。
同じ冒頭46秒の隣接差分0.2超を256位相で集計すると、旧RTはphase112へ112件集中（位相平均4.30、26.0倍）。
修正後RTの最大位相は12件（平均6.10、1.97倍）、v2 offlineは15件（平均6.36、2.36倍）。
旧版のブロック境界への集中はこの再録音では再現しなかった。
前回のcapture中はビルドも並走していたため、実測差をslot fix単独の効果とは断定しない。
高負荷でも出力の締切を必ず守れるという保証ではなく、期限を逃した場合はunderrunに計上して旧payloadを拒否する。
納品は全曲offline v2、RT確認は46秒に限る。
証拠：`tmp/song0094/click-fix-rt-validation.json`、`artifacts/song0094/click-fix-rt-validation.wav`、
`artifacts/song0094/click-fix-rt-analysis.json`。
