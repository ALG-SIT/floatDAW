# ADR-0040: Desktopの起動処理をmain スレッド外で行う

- 状態: 採用（window表示要件はADR-0089で更新）
- 日付: 2026-07-09
- 担当: Float DAWの保守担当者

## 背景

Tauri v2はapplication main スレッドで`.setup()` closureを実行する。以前のFloat DAW desktopは、プロジェクト ディレクトリ選択、session guard取得、自動保存復旧の提案、backup/recovery 読み込み planの承認、engine service開始、audio・HTTP・ブリッジ ランタイム開始をすべて`.setup()`内で行っていた。

このシーケンスではプロジェクト選択、自動保存 復旧、読み込み plan承認にTauri blocking ネイティブ dialogを使っていた。blocking callがmain スレッドのrun loopを止めると、そのrun loopを必要とするネイティブ panelが応答できずdeadlockする。`--project`なしで起動するとfolder picker表示後にhangする症状があった。

またfrontendはmount直後にランタイム依存Commandを呼ぶ。startupを`.setup()`外へ移すと、`DesktopRuntime`がmanageされる前にWebViewが存在するため、初期invokeにreadiness境界が必要となる。

## 決定

Dialog表示またはランタイム構築を伴うdesktop startupは、名前付きワーカー スレッドで`.setup()`外に置く。`.setup()`の責務は`AppHandle`をcloneし、`float-desktop-startup`をspawnし、Tauri イベント loopを直ちに開始できるようreturnすることに限る。

startup ワーカーは次の順序で処理する。

1. `--project`またはfolder pickerからプロジェクト パスを解決する。
2. `SessionGuard`を取得し、clean/unclean session状態を確認する。
3. 前sessionがuncleanの場合、自動保存 復旧を提案する。
4. backupまたは復旧 読み込み planを承認する。
5. プロジェクト serviceを開き、audio、HTTP、ブリッジ、自動保存、UI イベント ランタイムを開始する。
6. `DesktopRuntime`をmanageする。
7. main windowを表示する。

当時はmain windowを`"visible": false`にし、`DesktopRuntime`のmanage後にだけ表示していた。frontendは初期`query_state`、`list_drafts`、`semantic_summary`、`get_parameter_metadata`、`list_http_grants`、イベント subscriptionより前にpull式の`wait_until_ready`を呼ぶ。このCommandはidempotentでランタイム 状態がmanageされるまで待ち、イベント listenerのraceを避ける。

importやrelink dialogなど、Command ワーカー スレッドで実行されるTauri Command handler内のblocking ネイティブ dialogは許可する。`.setup()`や同期main-thread startup パスには追加しない。

## 後続決定

ADR-0089は、projectless homeをすぐ表示し、プロジェクト選択のキャンセルや読み込み失敗後もhomeを使えるようにするため、「プロジェクト ランタイムがreadyになるまでmain windowを隠す」という表示要件を更新した。startup処理をmain スレッド外へ置く規則、main スレッドからblocking dialogを呼ばない規則は引き続き有効である。

## 理由

Tauri イベント loopをblocking dialogより先に開始し、frontend初期処理をランタイム readinessと同期させる。

## 影響

- ネイティブ startup dialogをTauri main スレッドから呼び出さない。
- プロジェクト pickerがネイティブ run loopから駆動される。
- `--project <path>`は同じstartup ワーカーを通るdialogなしの起動を維持する。
- `.setup()`がreturnした後に起動失敗が起きるため、ワーカーが記録してapplicationを終了させる。
- frontend startupにreadiness Commandが一つ増える。
- ヘッドレスCIだけではネイティブGUIのデッドロックを完全に検査できないため、起動元の契約テストとmacOS実機での確認を行う。

## 検討した代替案

- **`.setup()`内でTauri async dialog APIを使う:** ランタイム構築が`.setup()`内に残り、既存の同期startup意味論の維持が複雑になる。frontend Commandとmanaged 状態のraceも解決しない。
- **ready イベントだけを送る:** listener登録前にイベントが発行されるとfrontendが取りこぼす。pull式Commandなら繰り返し呼べる。
- **loading UI付きでWebViewをすぐ表示する:** ランタイム依存invokeを各call siteで個別にguardしないとraceする。readiness gateをmount時に一元化する。

## 起動時のプラグインスキャン

起動ワーカーはプロジェクトを開く前に、アプリ共通のプラグインカタログを復元してバックグラウンドスキャンを開始する。VST3スキャナーはbundleのfingerprintがキャッシュと一致するプラグインを再検証せず、新規または変更されたbundleだけを隔離プロセスで検証する。スキャン中のカタログは最後に確認したVST3項目を保持し、タイムアウト時も検証済みの未調査項目を残す。

デスクトップの起動画面はスキャン段階と検出件数を表示する。要求開始から30秒後はHubまたは編集画面へ進み、残りの検査を非モーダルの表示で追跡する。パスが切り替わっても起動画面へ戻らない。失敗または進捗停止時は理由と未検査bundle数を示す。ヘッドレス起動も同じカタログマネージャを使うため、AIや自動化クライアントは起動直後から検索状態と完了状態を取得できる。

VST3は既存の単一worker内で27秒のパスを継続する。列挙完了後の未検査bundleが残る場合は追加パスを一度許し、それ以降は残件数が厳密に減る間だけ続ける。成功cacheを再利用し、個別scannerの5秒枠を確保できない末尾候補は次パスへ繰り越す。各パスの結果は共通catalogへ保存・公開する。

プロジェクトを開く処理はスキャン完了を待たない。catalog公開はmetadataだけを更新し、開いている曲のprocessor、state blob、automation、履歴、revisionを変更しない。必要なプラグインが未検査で開けなかった曲は、検査後に利用者が再オープンする。
