# 芝浦祭ライブ作曲デモ

来場者が「作曲をはじめる」を押し、選び方を決めると、Float DAW内蔵のAIパートナー（Codex ACP）がGPT-6 Luna / Fast modeで空のプロジェクトから8小節の曲を制作する。既存の`ExternalPartnerPanel`が接続・モデル設定・依頼・poll・会話と操作履歴を担当する。展示用NodeプロセスはCodexを直接操作せず、プロジェクトの用意・測定・保存・再生だけを担当する。

実際のReact UIを実バックエンドへ接続し、タイムライン・左インスペクター・下のミキサー・右のAIパートナーを表示する。DAWを直接操作でき、MIDIクリップを選んでピアノロールを開くなど通常の編集を試せる。説明・モデル・パート数・停止／ホームボタンは上部へまとめる。AIパートナーの操作、モデル・接続・アプリ設定の変更は展示では無効にする。設定保存やプロジェクト切替は展示プロキシでも拒否する。色は本体の`theme.css`と`theme.ts`を共有する。通常のワークスペースの初期レイアウトは変更しない。

初期画面はDAWのない全画面。「作曲をはじめる」で選択画面へ進み、「おまかせでつくる」なら制作へ、「イメージを伝える」なら専用入力画面へ進む。入力画面の確定後に初めて作曲を開始し、DAWを読み込む。戻る操作では生成しない。完成後の「ホームへ戻る」はプロジェクトを閉じて最初の全画面へ戻る。音符・波形の動き、カードの反応、画面遷移を本体の色で構成し、prefers-reduced-motionでは動きを止める。

おまかせの希望文は画面に表示する。入力する場合は雰囲気やジャンルなどを500文字以内で指定し、開始時にその回の希望として固定する。空欄では既定の希望を使う。ブラウザーのlocalStorageには来場者の文章を保存しない。希望はCodexへ送信され、3工程すべてへ音楽の希望データとして渡す。工程、権限、外部VST、8小節という展示の条件を変更する指示とは扱わない。

開始応答のチケットは親画面のメモリーだけで保持し、内蔵Partnerのセッション取得時に検査する。別タブや入口の再読み込みではACPを自動取得せず、既存曲を表示する場合も編集は可能だが、ACPの自動作曲は開始しない。

## 起動

展示では独立したネイティブウィンドウを使う。ビルド済みの`float-desktop --exhibition`、または`apps/desktop`で`bun run exhibition:app`を実行する。Windowsでコンソールを出さずに起動する場合は`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/start-exhibition.ps1`を使う。`-Runtime PATH`で検証済み実行ファイルを指定できる。

この起動版は既存の開発環境のNode.jsとフロントエンド資産を使う。`FLOAT_EXHIBITION_ROOT`で`apps/desktop`相当の場所を指定できる。ソースやNodeを不要にするインストーラーではない。前提の外部VST、音色、Codexログインは通常のFloat DAWと共通。

入口の「Language / 言語」で日本語・英語を選べる。画面遷移、入力例、工程説明、DAW本体、AIへの説明言語に反映し、主催者の保存済み言語設定は変更しない。完成済みデモは曲名・プロジェクトファイル名を表示せず、制作者のClaude Opus 5.5だけを案内する。

前提はNode.js、Bun 1.4.4、CodexのChatGPTログイン、GPT-6 LunaとFast modeの利用権、ネットワーク、音声出力デバイス。事前に通常のPartner画面でCodexログインを済ませる。既定以外のCodex設定ディレクトリを使う場合は、その`CODEX_HOME`を起動環境にも設定する。

```powershell
cd apps/desktop
bun install --frozen-lockfile
# 通常の開発起動と同じhelperビルド
node scripts/prepare-dev.mjs
cargo build --manifest-path ../../Cargo.toml -p float-desktop --bins
bun run exhibition --cloud-consent
```

`http://127.0.0.1:1435/exhibition`がブラウザーで開く。展示時はF11で全画面にする。`--cloud-consent`は展示主催者が依頼文と曲の情報をCodexへ送信することへの同意。Fast modeの利用量は契約のルールに従う。モデルを利用できない場合やFast modeを広告しない接続では、別モデルへ切り替えず停止する。

```powershell
bun run exhibition --cloud-consent --port 1436 --runtime C:\path\float-desktop.exe --output D:\FloatExhibition
```

展示サーバーの再起動後に完成曲を引き継ぐ場合は、`--resume-completed <UUIDディレクトリ>`を指定する。`verification.json`を確認し、保存済みプロジェクトを開く。作曲は再実行しない。

既定の保存先はWindowsでは`%LOCALAPPDATA%\FloatDAW\exhibition`。各回でUUIDのディレクトリを作り、その配下の`project`へDAWプロジェクトを保存する。Windowsの設定・音色ライブラリーは通常のFloat DAWと同じ`%APPDATA%\com.floatdaw.desktop`を使う。`FLOAT_CONFIG_DIR`または`--config PATH`で変更できる。既存曲を消去・上書きしてリセットしない。展示後の実データ管理と容量確認は主催者が行う。個別楽曲の制作記録を残す場合はAGENTS.mdに従いObsidian Vaultへ記録する。

## 進行と停止

1. 新しいランタイムと空のプロジェクトを作り、広告されたGPT-6 LunaとFast modeの選択結果を確認する。
2. リズム・和音、メロディー、ミックスの3工程をCodexへ順に依頼する。Massive X、HALion Sonic、Groove Agent SEなど、実カタログで利用できる外部VST音源を主役に使い、保存済みtrack presetやplugin presetを優先する。音符は毎回新しく作る。表示中の説明は工程の案内であり、成功判定には使わない。画面の操作履歴はFloatの実際のツールイベントから作る。

   前半2工程は依頼終了後に、クリップを持つパート数も検査する。最終工程では最新revisionで4パート以上のゲインが-15〜-12 dBに収まり、左右の定位も反映された時点でACPをcancelし、MCP権限を失効させて測定へ進む。モデルが調整を延々と続けることを防ぐための展示専用の終了条件であり、cancelの返答を音声の成功判定には使わない。自然に返答した場合も、後続の音声ゲートを通す。
3. 音符を持つVST3音源トラックと実際のplugin healthを検査し、全曲を`analyze_project`で測定する。最新revision、全範囲、非無音、true peakが-0.5 dBTP以下、検出クリッピングなしを要求する。offline fidelityが`plugin_load_readiness_unverified`だけでdegradedの場合は警告を保持し、次の実時間検証を追加条件とする。それ以外のdegradeやfailedは拒否する。解析結果は`verification.json`へ保存する。
4. 保存後に先頭へseekして実時間再生し、RTマスター出力を`playback.wav`へcaptureする。バックエンドの再生位置が解析した曲末へ到達すると停止する。各外部VSTトラックの非無音meter、再生中のhealth、captureのframes/peak/RMS/dropped_samples/non_finiteを検査し、結果を追記する。外部VSTが載っているだけでは成功にしない。ブラウザーで音声ファイルを再生する構成ではなく、DAWの出力デバイスから音が出る。
5. 停止後にもう一度保存し、再生中に遅延した外部プラグインstateの保存も処理してから次の操作を待つ。「もう一度再生」は完成した同じ曲を先頭から再生し、曲末で止める。Codexへの依頼や新しいプロジェクト作成は行わない。再生中に停止しても再度聴ける。「ホームへ戻る」でランタイムを閉じて最初の画面へ戻る。そこから改めて作曲や完成済みデモを選ぶ。自動で有料の生成を繰り返さない。

停止ボタンはtransportを止め、所有ランタイムを終了することで進行中のACP依頼も切断する。追加許可要求は自動承認せず、主催者向けの案内を表示する。起動90秒、起動を含む作曲5分、測定・再生2分の上限を設ける。作曲が終了した曲を、測定・再生の途中で作曲用タイマーが中断することはない。通信断・解析不合格・出力未確認も画面に表示し、完了扱いにしない。Ctrl+Cで展示サーバーと所有ランタイムを終了する。

サーバーは127.0.0.1にだけbindし、APIはHost/Originを検査する。Automationのbearer tokenはNode側だけで保持し、URLや来場者向けstatusへ出さない。DAW画面は同一originのプロキシを使う。プロジェクト変更は既存のAutomation/ACP、共通Agent API、CommandBusを通り、権限やrevision検査を変更しない。

## 検証

```powershell
node --test scripts/exhibition-runner.test.mjs
bun run build
bun run test
# 実アカウントで2サイクル実行（別ターミナルで--port 1436 --no-openを指定して展示を起動）
node scripts/exhibition-accept.mjs http://127.0.0.1:1436
```

展示機では実アカウントで2回以上開始し、別の空プロジェクトになること、タイムラインの増加、外部VSTの発音、曲末停止、停止と再開を確認する。利用可能な外部VSTがない・ロードできない場合は、内蔵音源だけで完了扱いにせず停止する。数値解析とmeterの確認は、人が音楽的品質を試聴したことを意味しない。offlineのreadiness警告も実時間captureとは区別する。

モデルと速度設定の参照: [OpenAI Docs: Speed](https://learn.chatgpt.com/docs/agent-configuration/speed)。

## ネイティブウィンドウの構成

展示の表示にはTauriが使用しているTao/Wryを使い、特権IPCを持たない専用WebViewを作る。Tauriの固定IPCグローバルとリモート投影アダプターを同じiframeへ注入すると起動できないため、表示プロセスとDAWプロセスを分ける。表示用WebView2のプロファイルも分離する。Tao/Wryは既存のTauri依存と同一バージョンで、MIT/Apache-2.0。新しい外部ランタイムやRT処理を追加しない。

Nodeのローカルホストは空いているloopbackポートを使い、DAWを`--exhibition-worker --automation-http-port 0`で起動する。workerは通常のネイティブイベントループ、音声デバイス、既存のAutomation/Production APIを持ち、メイン画面・メニュー・起動ダイアログは出さない。`AppHandle`があるので、外部VSTと内蔵デバイスの編集ウィンドウを開ける。新規Commandや権限の追加はない。個別エディタのinstanceスコープを維持し、ウィンドウの作成要求はUIスレッドへ渡して15秒でタイムアウトする。

外部VSTの浮動表示には表示プロセスのPIDを渡す。値が不正・未指定なら通常のworker PIDへ戻す。ネイティブエディタのロード不合格をgeneric editorで隠す既存の禁止条件も維持する。起動したコピーを通常アプリの最近使ったプロジェクトへ登録しない。

表示ウィンドウを閉じると、所有するNodeの標準入力を閉じる。ホストは再生・ACP・DAW・編集ウィンドウを終了し、ネイティブ側も待機に上限を設ける。終了・再起動の際に別の展示や通常プロジェクトのプロセスを止めない。

外部ウィンドウの実検証は、起動中のネイティブ展示のoriginを指定して`node scripts/exhibition-window-accept.mjs http://127.0.0.1:PORT`。実際のReact UIから、ミキサーの外部VSTとインスペクターの内蔵エフェクトを開き、返されたnative/genericの種類を確認する。Windows Computer Useで実画面も確認する。



## 完成済みプロジェクトの体験

ホームの「完成済みデモを開く」で指定の完成済みプロジェクトを開く。画面には作者のClaude Opus 5.5だけを表示し、曲名・ファイル名は表示しない。既定の元ファイルは`~/Downloads/ClaudeVoc.floatproj`で、`--demo-project PATH`で変更できる。存在しない場合は入口のボタンを表示しない。

開くたびに保存先の新しいUUIDディレクトリへ`project.floatproj`としてコピーし、コピーのパスだけをネイティブランタイムへ渡す。AI接続は行わず、再生・ミキサー・インスペクター・MIDIなどを自由に編集できる。展示プロキシはこのモードの`save_project`を拒否し、UIの保存ショートカットも無効。ネイティブ側の作業状態はコピーの独立したwork directory内に限られる。ホームへ戻ると再生を止めてランタイムを終了し、再度開くと元ファイルから新しいコピーを作る。元ファイルや音楽データはリポジトリに同梱しない。

実機検証は、展示サーバーを別ポートで起動して`node scripts/exhibition-showcase-accept.mjs http://127.0.0.1:1437`。ミキサーのゲイン変更、トラック名変更、ピアノロールでの音程変更、設定／保存の403拒否、音声capture、ホームへの戻り、再度開いた時の復元、元ファイルのSHA-256一致を検査する。ブラウザーの自動テストは`FLOAT_UI_TEST_PORT=1441 bun x playwright test exhibition-controls.spec.ts`で入口と戻りの遷移も検査する。
