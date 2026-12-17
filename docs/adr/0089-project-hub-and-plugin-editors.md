# ADR-0089: Projectless homeと隔離されたプラグイン エディター

- 状態: 実装方針として採用。gateはTask 0089で追跡する。
- 日付: 2026-09-13

## 背景

従来のネイティブ New/Open promptはエディター表示前に出ていた。Reactの既存`ProjectStart`は空プロジェクトを作る補助画面であり、プロジェクト選択画面ではない。engineを作成する前からSettingsとプラグイン discoveryを使える必要がある。

AUv2とVST3は、楽器、エフェクト、複数出力、サイドチェーン、状態復元、ネイティブエディターウィンドウに対応する必要がある。内蔵プラグインにも同等のエディターウィンドウが必要である。

## 決定

### Projectless homeとプロジェクト作成

Applicationは、プロジェクト ランタイムとは独立してSettings、recent プロジェクト、プラグイン catalogを管理する。Projectless shellはHomeをすぐ表示し、pull式startup 状態がreadyを示した後にだけエディターをmountする。明示的なプロジェクト CLIとnon-interactive/headless起動は既存方針を維持する。プロジェクト選択のキャンセルや読み込み失敗後もHomeを使えるようにする。Session ロック、復旧、終了処理は引き続きServiceが所有する。この表示方針はADR-0040の「プロジェクト readyまでwindowを隠す」を更新するが、main スレッドに関する規則は更新しない。

Factoryテンプレートとサンプルは変更せず、複製して新しい保存先に配置する。Userテンプレートには、保存済みプロジェクトと必要なメディア・プラグイン状態を含める。別セッションの実行中ロック、オートメーションの認証情報、履歴は含めない。既存プロジェクトを上書きしない。プロジェクトの編集とサンプルの生成にはCommandBusを使う。アプリケーション設定はプロジェクト編集に含めない。

ホームの「最近のプロジェクト」にあるゴミ箱は履歴の登録だけを外す。プロジェクトやメディアのファイルには触れない。

### 外部プラグインとネイティブ エディター

外部プラグインはADR-0015に従ってインスタンスごとに隔離する。macOSではプラグイン childがNSApplication、NSWindow、プラグイン ネイティブ viewを所有し、main スレッドでネイティブ イベント loopを処理する。audio ワーカーはこのloopを実行しない。Parent processのNSView addressをchildへ送らない。process境界を越えるcontrol messageは、open、focus、close、size、状態など上限のあるものに限定する。

macOSのプラグイン helperにはHardened Runtimeを適用し、外部プラグインを読み込むためのlibrary validation例外と、unsigned executable memoryの例外をhelperだけに付与する。PolyMAX SynthとUSYNTHは、後者がない署名済みhelperでコード署名無効ページによるSIGKILLを受け、raw helperと例外付きhelperでは同じclass IDの起動・エディター表示・終了に成功した。プラグインはchild process内で動作するため、この例外はmain applicationへ付与しない。unsigned executable memoryは`MAP_JIT`を使わない実行可能メモリーを許す。実行可能領域を必要とする第三者コードはchildに限って許可し、main applicationの保護は維持する。

内蔵エディターとgeneric エディターは制限されたapplication windowで表示する。エディターを閉じてもプロセッサーは停止しない。インスタンス削除またはプロジェクト終了時には、プロセッサー teardown前にviewを閉じる。

ネイティブ GUIのパラメーター 操作は検証し、既存パラメーター Command経由で反映する。一つの操作を一つの履歴 operationにまとめる。パラメーター以外の状態はnon-RT側で取得し、既存state-blob/preset機構でコミットする。編集を拒否した場合はコミット済み状態へ戻す。エディター表示のためだけにプラグイン インスタンスを複製しない。

制御側のArc handleは、無関係なグラフ再compile中も変更のないsandbox プロセッサーを保持する。プレビュー compileからそのプロセッサーへ書き込まない。ネイティブ supervisorはパラメーターごとの操作 IDと`BeginEdit`時点のコミット済みrevisionを追跡する。`PerformEdit`はプレビューだけを行い、`EndEdit`で一度だけコミットする。操作がdrop、malformed、古いの場合はコミット済み値へ戻す。Application側のUndoとパラメーター編集も同じネイティブ controllerに同期する。

切り離したプリセットは、インスタンス単位の`set_plugin_editor_parameters` トランザクション一回で適用する。検証失敗時に一部だけ適用された状態を残さない。

プラグイン記述子は役割とバス機能を公開する。バスの接続は明示的に定義し、コミット前に検証してプロジェクトへ保存する。循環接続と未対応の配置は、コミット前に拒否する。追加出力とサイドチェーンもレイテンシー補正に含める。グラフの構築・破棄とバスの調整はRT外で行う。

### 内蔵device エディター（追補、2026-09-15）

Float内蔵プロセッサーのdetached エディターは、genericなknob gridではなくdeviceごとのinstrument panelで表示する。

- EQは正確なcrossover response、pre/post analyzer trace、bandのdrag操作を表示する。
- Compressor、limiter、gateはtransfer curveまたはlevel 履歴を描き、threshold/ceilingのdrag、入力 メーター、gain-reduction メーター（analogue形式のGR needleを含む）を表示する。
- サチュレーター、コーラス、ディレイ、リバーブ、シンセサイザーは、それぞれ伝達曲線、変調、反復パターン、減衰、ADSRとフィルター特性を表示する。

CurveはDSPと同じ式で計算する。layoutが参照するパラメーターをインスタンスがすべて公開する場合だけ固有layoutを使い、それ以外はgeneric gridへ戻る。

操作はCommandBusの境界を維持する。ポインターやキーの操作では`preview_plugin_editor_parameter`を呼び、実行中のグラフで表示用の値だけを書き換える。リビジョン、履歴、プロジェクト状態は変更しない。操作を確定したときに`set_plugin_editor_parameter(s)`をリビジョン検査付きで一度だけコミットする。減衰とサステインのような複数パラメーターの変更は、一つのトランザクションとUndo操作にまとめる。Escape、ポインター操作のキャンセル、コミット拒否時には、確定済みの値を再表示する。

Engineは、内蔵プラグイン以外、catalog外の値、レイテンシーを変えるパラメーター（limiter lookahead）、automation中のパラメーターに対するプレビューを拒否する。次のcompileでプレビュー中プロセッサーを引き継がないため、採用しなかったプレビューがrebuild後に残らない。

`get_plugin_editor_meters`は内蔵プロセッサーの`process_frame`の前後でインスタンスの値を取り、固定長のアトミック領域へ記録する。この領域には入出力のピーク保持値、処理済みフレーム数（無音時の表示用）、EQが使う処理前後各2048サンプルのリングを含める。Serviceスレッドでリングを解析し、20 kHzまでの周波数成分を0.1 dB単位に縮約して送る。プロセッサーから取得したゲインリダクションは、ミキサー用とエディター用の別々の保持値に加える。これにより、ミキサーのメーターと開いているエディターが互いのピーク値を消費しない。二つのCommandはエディターウィンドウのlabelでインスタンスを特定し、メインウィンドウと`plugin-editor-*`ウィンドウの両方で使えるようにする。

物理音源は出力側のリングだけを持つ。エディターはその FFT から支配的な音高を推定し、第1〜8倍音を表示する。音高は発音イベントの一覧ではなく、低域や多声音で推定できない場合がある。鍵盤に示す範囲は DSP が明示的に持つ楽器モデルの範囲を使い、定義のないモデルには表示しない。ピアノの A0〜C8 は音色モデルの校正範囲であり、MIDI 入力を拒否する境界ではない。

## 理由

プロジェクト管理とプラグイン編集windowをプロジェクト ランタイム・audio処理から分けることで、プロジェクトを開く前の操作を可能にし、外部プラグインのUIや遅延をhostのmain/audio スレッドへ持ち込まない。編集値は既存Command、revision 検査条件、Undoを通す。

## UXと検証

既存design トークンと翻訳を使う。apple-design、emil-design-eng、design:ux-copyの方針に従い、即時feedback、見えるkeyboard focus、focus復元、具体的なaction label、実行可能なエラー表示、reduced-motionを扱う。通常のDAW操作に装飾animationを追加しない。起動時にプラグイン scanの完了を待たない。

ヘッドレスの契約テストで編集、保存、接続、失敗時の動作を確認する。`floatui`ではReactの表示とバックエンドの状態が一致することを確認する。ネイティブのコンピューター操作テストとE2Eテストでは、実際の起動、外部エディターへのフォーカス、サイズ変更、ライフサイクルを確認する。実機での音声キャプチャと、リリース時のCPU・コールバック計測は、NullBackendやfixtureで得た結果と分けて記録する。

AUv3、VST2、ARA、macOS以外でのlive テストはこのdelivery範囲外である。bundleがインストール済みであるだけでは互換性を確認したことにならない。licenseまたはhardwareが利用できない項目は成功扱いにせず、未確認として記録する。

## 追補: macOS application launch（2026-10-04）

Childは`NSApplication.run`を使わずAppKitを手動pumpする。通常`NSApplication.run`は[`finishLaunching`](https://developer.apple.com/documentation/appkit/nsapplication/finishlaunching%28%29)を呼ぶ。`NSApplication`を作成してAccessory 方針を選ぶだけでは、ネイティブ open/show protocolが成功を返してもADSR エディターは表示されなかった。管理されたコピーでは、helperがpresentation前にlaunchを完了する変更だけを加えるとネイティブ windowが実際に表示された。GUI executableのMach-O UUIDは維持された。

明示的なネイティブ windowを表示する直前（immediate-showまたはhidden-view show）に、main スレッド上でlaunchを一度だけ完了する。AppKit call中にlaunch notificationからpresentationへ同期再入する可能性があるため、AppKit呼出し前にprocess-local guardを設定する。Audio-only 初期化とhidden parent作成時には従来方針を維持し、launchを完了しない。この変更はエディター インスタンス、権限 付与権限、状態変更、RT操作を追加しない。

Main-thread ネイティブ subprocess fixtureは、両presentation経路、再入、off-main show拒否、繰り返しshow/hide、初期化中にlaunch notificationやwindowが発生しないことを確認する。実windowが見えたことだけではサンプル割り当てやvendor DSP互換性は確認できない。

## 追補: ネイティブ エディターのstacking

Generic エディターはmain windowのTauri childである。ネイティブ（CLAP/VST3/AU）エディターはsandbox process内で作るため、AppKit child windowにもhost windowの安全なWin32 ownerにもできない。Cross-process ownerを設定すると入力 キューが結合し、プラグイン hangでhost UIまでfreezeする可能性がある。そのためネイティブ エディターは一般的なDAWと同じく、Float DAWがactive applicationの間だけ前面に浮かせる。

- hostは`sandbox_command`で`FLOAT_HOST_PID`を設定する。childは正の整数か検証し、欠落/不正値ならfloatさせない。
- 純粋関数`editor_stacking::should_float(host, own, foreground, foreground_parent)`は、foreground processがhost、sandbox自身、hostをparentとする兄弟sandboxのいずれかならfloatさせる。一つのプラグインを選んでも別プラグイン エディターをDAWの背面へ隠さない。
- macOS（`native_editor.mm`）では`NSWorkspaceDidActivateApplicationNotification` observerとイベント pump内のthrottled pollを使い、`FloatNativeEditorWindow`だけを`NSFloatingWindowLevel`または`NSNormalWindowLevel`へ切り替える。Windowには`hidesOnDeactivate = NO`と`FullScreenAuxiliary`を設定する。再level時にapplicationをactivateせず、focusを奪わない。
- Windows（`native_editor.rs`）ではGUI スレッドのout-of-context `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`で`HWND_TOPMOST`/`HWND_NOTOPMOST`を切り替える。`SWP_NOACTIVATE|NOMOVE|NOSIZE`を使い、topmostを解除するときは、新しいforeground window（それ自体がtopmostの場合を除く）の直後へwindowを置く。
- Linuxにはネイティブ エディターがないため変更しない。

## 追補: 開発起動からホームへの引き継ぎ（2026-10-21）

ホームへの復帰では引き続き別プロセスを起動し、未保存確認、編集のfreeze、session lockの引き渡しと、起動失敗時のrollbackを維持する。`tauri dev`では、CLIが最初のアプリプロセスの終了を検知するとViteも停止するため、後継プロセスだけが残るとホームを表示できなくなる。

Tauriの`run_return`で元のウィンドウとランタイムの通常終了を完了した後、開発ビルドだけは後継プロセスの終了を待つ。待機をイベントcallback内で行わず、プラグインホストと音声、バックグラウンドworkerを終了させてから、CLIが所有する開発サーバーの寿命を保つ。繰り返しホームへ戻る場合も各プロセスが直接の後継を待ち、最後のウィンドウを閉じると待機とCLIが終了する。埋め込みUIを使う`custom-protocol`ビルドは後継を待機しない。

## stackingの検証状態

stacking方針の単位 テストはLinux CIで実行し、Windows targetは型検査した。macOSとWindows実機での確認はstacking追補時点では未完了である。

## 追補: ホーム復帰先の準備確認（2026-10-29）

ホーム復帰では、後継プロセスを生成できただけでは元のアプリを終了しない。後継のmain windowの表示要求が成功し、動作中のフロントエンドがHub状態を取得したことを確認してから引き継ぎを確定する。これはWebViewとIPCの起動確認であり、描画ピクセルの検査ではない。別プロジェクトを直接開く既存の引き継ぎ経路は変更しない。

一時ディレクトリ内のready通知とatomic renameによるcommit通知を用い、commit前は通常のプロジェクト選択とテンプレートからの作成を拒否する。起動時のプラグイン検出を考慮し、準備確認はmain threadを占有せず最大180秒待つ。後継が先に終了する、または期限内に準備できない場合は、後継の停止と終了確認を済ませてから既存のsession lock復元経路へ戻り、元の画面でエラーを示す。後継の終了確認に失敗した場合は安全に編集を再開できないためfatalとして扱う。

commitは取り消さず、その後のプロジェクト選択を後継へ任せる。一時ファイルはcommitを受け取った後継、または失敗した親が片付ける。環境変数から受け取るディレクトリを検証し、既知の通知ファイルだけを削除する。
