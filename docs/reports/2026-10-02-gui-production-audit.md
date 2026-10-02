# Float DAWのGUI制作監査と修正（2026年10月2日）

保存によってUndoの対象が変わる問題、停止後もAUの音声が繰り返される問題、プロジェクト切り替えと終了処理の競合を修正した。GUIでは、ノブやフェーダーの操作、オートメーション編集、故障したプラグインへの移動、汎用パラメーターの検索を改善した。

実GUI検証に使用したソースのRustテストは945件、フロントエンドのVitestは516件、Chromiumの操作テストは45件が成功した。macOSの実GUIでも、保存後のUndo・Redo、停止後の無音、プラグイン故障からの復旧、内蔵音源による制作と再読込を確認した。一方、ベンダー画面内のノブ・プリセット操作と、プロジェクト切り替え時の保存確認の3択は実操作を完了していない。

本書は、`codex/gui-plugin-performance-ux`の開始コミット`1d1feb4`以降の監査結果を記録する。[10月1日の監査](2026-10-01-gui-plugin-performance-ux.md)を補足し、最終結果を機能ごとに整理した。T番号は調査時の識別子であり、独立した原因の件数を表さない。

## 検証条件と証拠の読み方

元の制作プロジェクトを変更せず、20トラック、124クリップ、22外部プラグインのコピーを使用した。Kontakt AU/VST3、Vital VST3、Raum、Ozoneなどを含む。GUIの検証対象はmacOSのWKWebViewで、基本のウィンドウ寸法は1280×800だった。

操作検証の一部には、実機の代わりに音声処理を駆動するNullBackendを使用した。CoreAudioの計測は別の試行で行っている。Chromiumの操作テスト、NullBackend、実機出力は条件が異なるため、結果を分けて記載する。

証拠は、Git管理対象外の`tmp/gui-audit-20261002/`に保存した。本文のログ・画像名はこのディレクトリを基準とする。`v29`などの接頭辞はビルドと検証試行の識別子で、製品のバージョン番号ではない。生ログ、画像、WAV、検証用プロジェクトはコミットに含めない。

最終の製品ビルドはv40で、ソースのSHA-256は次の値だった。`source-fingerprint-v40.json`には本体、floatctl、プラグインホスト、スキャナーのバイナリハッシュも記録した。v42は同じソースとバイナリを鮮度検証して再梱包したものである。

```text
63c26681f90241545a28f63c73bb7a8f23f1cfdd444f34b4416eddf2dae51fee
```

## 保存・Undo・プロジェクト切り替え

### プラグイン状態の取得でUndoの対象を変えない

保存時のプラグイン状態取得が通常の編集履歴に入り、フェーダーを一度Undoしても音量が戻らなかった。さらに、Undo後の保存でRedoの履歴が消える場合があった（T01–T03、T47、T79）。

状態取得には専用のCommandBus処理を設け、編集履歴の位置とRedoを保持する。同じプリセット区間の状態参照だけを更新し、明示的なプリセット変更の境界は保護する。履歴は共有参照で保持し、変更が必要なときだけコピーする。

実GUIでは、音量を−16から−15.5 dBへ変更して保存し、Cmd-Zで−16 dB、Cmd-Shift-Zで−15.5 dBへ戻ることを確認した。再度Undoして保存した後もRedoが可能だった。証拠は`native-v38-gain-saved.json`と`native-v38-restored.json`にある。

Undo・Redoの承認は、元のCommand名ではなく実際に実行する逆操作に合わせた。確認ダイアログの前後を期待revisionで束縛し、確認中に別の編集が入った場合は、違う履歴項目を操作しない（T112、T119）。実GUIでは削除した11クリップの復元を確認した。確認中に別編集を行う競合は回帰テストの確認範囲である。

### 保存完了と復旧用の自動保存を区別する

一部のプラグイン状態を取得できなくても、取得済みの状態とアレンジは保存する。失敗したインスタンスには以前の状態参照を残し、未完了を表示する。再生・録音中に状態取得を延期した場合も、完全保存とは扱わない（T04–T06、T52、T72、T87、T91、T114）。

手動保存と復旧用の自動保存は、別々の結果として管理する。自動保存が成功しても、直前の手動保存の警告は消さない。テンプレート作成とプロジェクト切り替えは、それぞれの保存要求の結果を確認し、取得延期や未完了があれば終了を拒否する。

ベンダー内部の状態は、プロジェクトのrevisionが変わらなくても変化する場合がある。そのため、停止中に外部プラグインが存在するときは、既存の2分周期で状態取得を試みる。自動保存は保存用の投影から作り、実行中のrevision、履歴、Undo・Redoを変更しない。

停止中の260.69秒、27回の観測では、revisionと履歴が変わらず、取得延期・未完了も発生しなかった。一方、復旧データには15インスタンスの状態参照の差があった。この場合のUnsaved表示は、通常の保存データより復旧データが新しいことを示す。revisionが同じという理由だけでSavedへ変更する修正は行っていない。証拠は`native-v37-recovery-ahead-diff.json`にある。

### 復旧データを同じ保存元に限定する

同じrevisionの古い自動保存を、別の保存データへ適用しないよう、基底のmanifestのダイジェストを自動保存に記録する。等しいrevisionの復旧には、そのダイジェストの一致を要求する。従来形式の、revisionが新しい復旧データの読込は維持する（T89、T118、T121）。

復旧専用のプラグイン状態もGCの対象へ登録し、プロジェクトの排他ロックを取得した起動処理からGCを実行する。破損したメタデータや別セッションの使用中には削除を進めない。これらは保存・起動の回帰テストで確認した。実際のクラッシュ後にGUIから復旧を選ぶ試験は未実施である。

### 切り替え中の編集と終了処理を直列化する

プロジェクト切り替えでは、未確定のネイティブ編集を確定してから編集受付を閉じる。その後の未保存判定、保存、Serviceの書込停止、セッション解放を一つの遷移として扱う。保存判定後に新たな編集が入り、終了時だけ確定されて失われる問題を防ぐ（T137、T140、T146）。

インポートも受付と終了待ちの対象にした。同期のディスク書込を登録し、非同期ジョブのハンドルがまだ接続されていない期間も終了処理が待つ。同じIDの実行中ジョブは重複登録を拒否する。

一時的な切り替え待機と、取り消せない終了処理は別の状態にした。通常のCancelや回復可能な起動失敗では受付を戻す。終了処理が始まった後は、遅れたCancelの完了通知が来てもインポートやネイティブ編集を再開しない。修正前の回帰テストは失敗し、修正後はdesktop lib 126件、handoff 7件、import flow 11件が成功した。import flowの1件はignoredである。証拠は`admission-terminal-*.log`にある。

設計は[ADR-0095](../adr/0095-plugin-state-capture-and-undo.md)に記載した。保存確認ダイアログの実操作には、後述の制約が残る。

## プラグイン処理とネイティブエディター

### 状態取得中にも照会・編集を処理する

AU/VST3の状態取得とオフラインレンダーを、Serviceとは別の個数制限付きワーカーへ移した。遅いベンダー処理を待つ間も、Serviceは照会や編集を処理できる。CLAPには呼出しスレッドの制約があるため、Service上の取得を維持する（T07–T11、T54、T65–T78）。

取得開始時のプラグイン、処理インスタンス、編集世代を照合し、編集後の古い状態を採用しない。A→B→Undo Aのように見かけが元に戻る場合も検査する。他のインスタンスの取得成功分は、保存時点の最新アレンジとともに保存する。

取得ワーカーは一つで、互換なSave・Autosave要求は最大8件まで集約する。超過や非互換の要求には構造化したbusyエラーを返す。状態取得とPlay・Recordは共通の原子的な予約で排他し、再生や録音の開始失敗では位置とメトロノーム状態を戻す。

これらは、取得処理を意図的に止めた回帰テストで確認した。ベンダー自身のロック待ちと既存の90秒タイムアウトは残っている。ワーカーへの分離だけで、すべての保存要求が短時間で終わるとはいえない。

### ネイティブ編集の確定境界を保存に反映する

ネイティブ画面から届くBegin・Perform・Endを、CommandBusの確定または巻き戻しまで追跡する。イベントを読み出しただけでは保存可能とせず、消費側の完了通知も確認する。欠落、オーバーフロー、復元失敗などで確定できない状態は、完全保存として扱わない（T12–T13、T73、T80–T81、T85、T122–T129、T132–T137）。

Begin・Endを伴わない値変更は、180 msの保留でまとめ、最大1秒で確定する。GUIのSave・Undo・Redo前には保留を明示的に確定する。一方、明示的なBegin・Endの意味は維持し、未完了の編集がある履歴操作は拒否する。

復元時の通知を抑制する処理は、パラメーターと値の組に限定した。ユーザーが別の値を入力した後に元の値へ戻した場合、その入力は抑制しない。終了済みセッションの回収、値を変えないBegin→End、古い保留の期限切れも回帰テストへ追加した。

AU/VST3のSDKコールバックを通す契約テストと、ネイティブ編集管理のテストは成功した。ただし、最終ビルドでベンダー画面内のノブやプリセットを実操作した証拠はない。イベントを通知しないベンダー独自の操作も、整合性の保証範囲には含めない。

### Vitalの開閉と故障復旧

Vitalでは、ネイティブ画面を閉じるたびに描画資源を破棄すると、GPUの終了待ちで90秒停止する場合があった。SDKの破棄順序を修正した後も再現したため、VST3ホストごとに画面を一つ保持し、通常のcloseでは非表示、reopenでは再表示する方式に変更した。実際の切離しはshutdown時に行う（T86、T90、T92–T94）。

AppKitの表示・非表示アニメーションも無効にした。修正後の実GUIで30回の開閉が成功し、closeの中央値は13.235 ms、最大は38.675 msだった。別の即時close→shutdown試験では、15個の新規Vital子プロセスが強制終了なしで終了した。過去の試行で500 ms期限による強制終了が1件あり、その失敗記録は保持している。

非表示の画面を保持する方式にはメモリー負荷がある。48 kHz、最大128フレームのホストで、未表示時のRSSは201,632 KiB、表示後に非表示にした状態では407,344 KiBだった。差は約201 MiBである。GPUメモリーの計測ではなく、他のVST3に同じ負荷が生じるかは未確認である。

故障復旧では、検証用コピーのVital子プロセスだけを意図的に停止した。本体と他の21インスタンスは動作を続けた。GUIの警告から該当トラックへ移動してRetryし、保存・再読込後に22インスタンスすべてがAvailableへ戻った。証拠は`native-v37-prism-fault-located.png`と`native-v38-restored.json`にある。

### SDKのABIと時間情報を修正する

AUの`HostCallbackInfo`は、Rustのフィールド順とtransport callbackの引数がApple SDKと一致していなかった。SDKでコンパイルする検査を追加すると、フィールドのオフセットはRustの24に対しSDKは8で失敗した。宣言を修正し、SDKの実際のコールバック型からtempo、musical position、transport v1/v2を呼ぶテストを追加した（T113）。特定の過去のクラッシュとの因果関係は未証明である。

VST3の画面リサイズ用FFIにも、viewとcontextの引数順の不一致があった。公開C++関数とRust宣言を一致させ、その関数を通すSDK契約テストで検査した（T99）。ベンダー画面内からの実リサイズ操作は未確認である。

AUの状態保存は、文書用の`ClassInfoFromDocument`を優先し、非対応のAUでは従来の`ClassInfo`へ戻す。transportでは正しいloop範囲と明示的な不連続世代を渡し、競合するスナップショットの読出しに失敗したときは、無関係な120 BPMやbeat 0を返さずエラーにする（T61、T115–T117）。仕様の参照先は[ADR-0094](../adr/0094-plugin-production-lifecycle.md)にまとめた。

## 再生停止と録音

### AUのレンダー時計を再生位置から分離する

停止後も音が続く問題は、停止から10分以上経過した実出力でも再現した。最初のノート解放修正後も、512フレーム周期の完全に同じ出力が繰り返され、無音にならなかった（T97）。自動テストの成功だけで、この問題を解決扱いにはしなかった。

原因は、AUのレンダー用sample timeを、ブロックごとに停止したプロジェクト位置へ戻していたことだった。[AudioUnitRenderの契約](https://developer.apple.com/documentation/audiotoolbox/audiounitrender%28_%3A_%3A_%3A_%3A_%3A_%3A%29?language=objc)に合わせ、処理ブロックごとに進む時計を設けた。ベンダーへ通知するプロジェクトの再生位置は従来どおり維持し、同じ処理周期の複数出力バスには同じtimestampを渡す。

修正後は、実GUIのPlay・Stopで取得した15秒以上のマスター出力の末尾3秒が厳密な無音になった。v36でも、Stringsをsoloにして80秒位置からGUI SpaceでPlay・Stopし、末尾3秒のpeak・RMSがともに0だった。droppedと非有限値も0である。証拠は`native-v36-key-stop-80s-analysis.json`にある。Spaceでの成功を、停止しなかったマウス試行の成功とは扱わない。停止クリック直後の遅延と、すべてのベンダー・負荷条件は未測定である。

### 編集後も発音中のノートの所有情報を保持する

処理インスタンスを再利用しても、グラフ更新でノート台帳を作り直すと、旧グラフで発音したノートの所有情報を失う。このため、再生中にクリップを削除した後もノートが残る場合があった（T100、T111）。

外部処理インスタンスとノート・sustain台帳の寿命を一致させた。解放イベントのキューが満杯なら、解放を再試行し、完了後に新しいノートを送る。同音重複の件数もu8からAtomicU32へ変更した。キューが満杯のケースは合成環境の契約テストで確認した。

実Kontaktでは、再生中にStringsの11クリップを、許可済みの検証用操作で削除した。クリップ数は124から113となり、マスター出力はほぼ無音まで減衰した。GUI Undoで124クリップへ戻し、保存後もRedoを保持した。証拠は`native-v36-strings-removed-valid.wav`と`native-v36-saved.json`にある。最初の削除要求は承認不足で拒否されたため、その試行のWAVは削除成功の証拠に含めない。

旧AU/VST3 adapterの短い末尾ブロックでは、前ブロックの出力を今回の長さで読み、音声の順序を崩す問題も修正した（T82）。固定128フレームの遅延に合わせたFIFOを共有し、可変長ブロックの連続出力をbit-exactで検査した。現在のGUIの外部処理はこのadapterを通らないため、実GUIの音切れ原因とは扱わない。

### 入力と録音結果の集計

mono録音に対し、ステレオ入力しか提供しないデバイスを利用できるよう、割当てのないdownmix処理を追加した。録音の欠落サンプル数はtakeごとにリセットし、停止時の二重加算を修正した（T109–T110）。エンジンとdesktopの録音回帰テストは成功した。実デバイスによる録音と、実MIDI機器からの重複入力は未確認である。

## GUIの操作と表示

### ノブ・フェーダーと状態表示

ノブの数値入力では、既存の数値を選択し、新しい入力が末尾に連結されないようにした。空値、不正値、Escapeによる取消も検査する。装飾用の針がドラッグを妨げる問題と、Shift切り替え時の値の飛びを修正した（T22–T26、T57–T60）。

ホイール入力は短い操作を一つのcommitにまとめ、ドラッグ・キーボード・取消への切り替え時に古いタイマーを破棄する。sliderにフォーカスがあってもUndoやSpaceが利用できるよう、文字入力との判定を分けた。Piano RollのツールバーからDeleteやCmd-DがTimelineへ伝わる問題も、パネル境界で修正した（T104）。

状態表示では、同じrevisionでも保存状態、backend、取得延期などの実行時情報を更新する。古い保存結果にはsequenceによる検査を行い、より新しい状態を上書きしない。IPCの一時失敗では既存のカタログを保持し、メーター値が変わらないときは参照を再利用する（T14–T21、T34、T40–T43、T77、T88、T106）。

### Timelineとオートメーション

Timelineのルーラーは48 pxにし、上24 pxに目盛りとtempo、下24 pxにmarkerを表示する。描画、hit-test、トラック配置、左ヘッダーで同じ寸法を使う。markerの右クリックメニューは、スクロールコンテナの座標で配置する（T144–T145）。

実GUIでは、下段へスクロールしてもルーラーが固定され、marker名が目盛りを遮らないことを確認した。Rename・Deleteメニューの位置と、ルーラーからのseekも確認した。証拠は`native-v38-sticky.png`と`native-v38-marker-context.png`にある。

オートメーションでは、775点のlaneの1点を動かすだけで全点を再挿入し、Batch上限64を超えていた。期待する点を指定する単一点更新・削除Commandへ変更し、曲線、拒否、Undo・Redo、all-or-nothingをテストした。実GUIでも1点のドラッグ後に775点を維持し、Undoで全点と曲線が元に一致した（T95–T96、T101–T103、T120）。

トラックのGain・Panをオートメーション対象へ追加し、折り畳んだlaneの描画、展開行の座標、短いクリップの移動領域を修正した。Gain・Panのlane作成とUndoは実GUIで確認した。短いクリップの移動と、折り畳み表示の全ケースは自動テストの確認範囲である。

### パラメーターと素材の検索

Device Chainの汎用パラメーターも48件ずつのページ表示にし、検索は全件を対象とする。effectを切り替えると検索とページを初期化する。ノブにはmetadataの既定値とstepを渡し、double-clickで下限ではなく既定値へ戻す（T35、T130、T138–T139）。

Vitalの2,983件に対して、実GUIのNextを1回押すと1/63から2/63へ進んだ。Voice検索では、最初のページにないVoice Transposeを含む9件が表示された。別effectへの切り替えでは、検索が空、ページが1/63へ戻った。証拠は`native-v40-grid-search.png`と`native-v40-final.png`にある。

VST3から正規化値しか取得できない場合は、値域を`0–1`と表示する。HzやdBへの推測変換は行わない。現在値がSDK由来であることの独立検証と、外部generic controlのリアルタイムpreviewは未完了である。

Loop Libraryは50件単位のページ表示と、名前・パス・タグの全件検索を追加した。65件のfixtureで2ページ目の素材をimportできることを確認した。バックエンドの再帰列挙そのものの上限は変更していない（T48–T49）。

### その他の画面と設定

トラック並べ替えではドラッグ元のIDを使用する。録音ボタンの押下領域とArm・Disarm表示を修正し、ミキサーのinsert領域を固定高にしてフェーダーを揃えた。プラグイン読込中も名前を残し、エディターのタイトルにはカタログ名、トラック、slotを表示する（T27–T33）。

音声出力を利用できない場合は、原因と設定へのリンクを表示する。primaryボタンのhoverで文字が淡色背景に埋もれる問題、Startup Hubの二重開始フロー、Default Inputの空IDも修正した（T55、T71、T105、T107–T108）。

設定ファイルは一時ファイルからのatomic renameとプロセス間ロックで更新する。ウィンドウ寸法は一つのバックグラウンドワーカーでまとめて保存し、resizeごとのmain thread書込を避ける。設定の並行更新は4プロセス×20更新の回帰で確認した（T36–T37、T50–T51）。

## 性能と開発用ランチャー

### CoreAudioの計測結果

実機計測は、release、20トラック、124クリップ、22外部プラグイン、project 48 kHz、device 96 kHz、実callback 1,024フレームで行った。GUIからPlayし、0.5秒間隔で150回照会した。壁時計の観測時間は74.772692秒、transportは74.773333秒進み、差は約0.641 msだった。

| 指標 | 結果 |
| --- | --- |
| query_stateの往復時間 | p50 15.6037 ms、p99 17.2250 ms、最大18.3039 ms |
| engine xrun | 観測区間の増分0 |
| 22プラグインのunderrun | 各インスタンスの増分0 |
| health | 開始・終了とも22インスタンスがAvailable |
| マスター出力 | peak 0.8599955、RMS 0.1445545 |
| 出力欠落・非有限値 | ともに0 |

証拠は`native-v37-performance-summary.json`、`native-v37-performance-capture.json`、`native-v37-performance.wav`にある。この計測は単一条件であり、低buffer、他の機器、他の曲、長時間運用を保証しない。callback p99約10.6667 msは呼出し間隔で、DSPの処理時間ではない。

以前の試行では、Undoから約7秒後にunderrunが増加した。時刻が一致しないためUndoを原因とは判定しない。また、WAVの隣接サンプル段差は打楽器でも生じるため、基準音声との比較なしにglitchと判定しない。これらの訂正は`plugin-health-v17.jsonl`と`native-audio-v17.wav`に基づく。

### 再構築と転送の負荷を減らす

変更のない外部処理インスタンスは、条件が一致するときに再利用する。フェーダーやクリップのスカラー編集では不要なグラフ再構築と外部parameter再投入を避ける。snapshotの履歴・metadataは共有し、healthを照会ごとに一度だけ投影する。UnixStreamのJSONはバッファ付きで書き、改行時にflushする（T08–T10、T38–T39、T44–T46、T69–T70）。

sandboxの未使用領域へのzero-storeと重複入力書込も削減した。22 chains、512フレーム、local fallbackのrelease benchを5×2,000回実行し、中央値は95,388 nsから81,781 nsへ減少した（14.3%）。これはsandboxのローカル処理の比較で、CoreAudioや実ベンダーの速度改善率ではない（T98）。

デバイスが要求bufferを受け付けない場合は、対応範囲へ事前調整する。画面とdeadline判定には実callbackのフレーム数を使用する。System Defaultを適用するとproject 48 kHzが意図せず44.1 kHzへ変わる問題も修正した（T53、T62–T64）。

### 古いビルドと実行中バンドルの上書きを防ぐ

`gui:launch --no-build`は、ソースと4バイナリのSHA-256を照合し、欠落・混在・古いソースを拒否する。Vite・TypeScript設定、HTML、public assetsも入力に含めた（T84、T141）。

さらに、起動ごとに別のgenerationへmain・helper・scannerを配置する。固定bundleを上書き・再署名する旧方式では、開いているファイルの同じinodeの内容が変わることをfixtureで確認した。新方式は実行中のgenerationを書き換えず、deep・strictの署名検証を通して起動する（T147）。

ViteにはRustのtargetを監視対象から除外する設定を追加した。`src-tauri/target`のsymlinkが約84 GBの生成物へつながり、既定watcherが追跡していたためである。回帰テストではtargetの変更通知だけが除外され、通常のsource通知は維持された。修正後のserial UIテストではVite RSSは約180–190 MiBで、OOMや接続拒否は発生しなかった。以前の4 GB heap OOMの単独原因まで証明した結果ではない（T131）。

## 実GUIでの制作と終了確認

内蔵音源だけの新規プロジェクトは、Startup HubのNew ProjectからネイティブSave pickerで作成した。MIDIトラックとクリップへC4を描き、Float SynthのPad presetを適用した。Transpose +1でC#4へ変更し、GUI UndoでC4へ戻して保存した。

再読込後はrevision 6、1トラック、1クリップ、key 60、velocity 96、start 217600、length 480000を保持した。実マスター出力は48 kHz stereo、2,719,872フレーム、peak 0.0379227、RMS 0.00340765、dropped・非有限値0だった。GUI Stop後の末尾3秒は厳密な無音だった。証拠は`builtin-v38-saved.json`、`builtin-v38-reopened.json`、`builtin-v38-capture.json`、`builtin-v38-tail.json`にある。反映されなかったdrag試行は、ノート移動の成功に含めない。

外部プラグインを含むコピーも、最後に検証用BPM 129を元の128へ戻し、GUI Saveでrevision 323、Saved、取得延期・未完了なし、20トラック・124クリップを確認した。正規shutdown後は本体・helperの残留がなく、automation discoveryも消え、ランチャーはexit 0だった。証拠は`native-v42-restored-final.json`と`gui-trace-v42.log`にある。

直前の起動では、shutdownの応答後もsession lockが残り、再起動が拒否された。応答だけで退出完了とせず、所有プロセスとdiscoveryの消失を確認してから再起動した。

## 未確認事項とクラッシュの評価

### プロジェクト切り替えの保存確認

Finderの「このアプリケーションで開く」から、実行中と同じgenerationを指定した。BPMに未保存変更がある状態で切り替えを要求すると、編集受付が止まり、後続Undoが構造化エラーで拒否された。

保存確認はFloatのウィンドウとは別のUserNotificationCenterに表示された。画像ではUnsaved ChangesとSave・Don't Save・Cancelを確認した。使用中のdialog実装は親なしの非同期alertで、sampleも応答待ちと一致した。alertの欠如やoff-main呼出しの誤用は立証していない。

CUAはUserNotificationCenterの操作を安全上の理由で拒否したため、3択の入力試験を完了できなかった。制限を他の入力技術で迂回していない。待機セッションは公式shutdownで終了したが、保存確認のwindow 433が残った。手動でCancelを押して閉じる必要がある。この操作を行っても、終了済みセッションの切り替え成功の証拠にはならない。証拠画像は`native-v40-warm-system-alert.png`である。

### クラッシュ報告との対応

ユーザーが報告したクラッシュの対象、時刻、操作と一致する原因は未特定である。10月2日のFloat本体のcrash IPSは、ユーザー・システム・Retiredの検索で見つからなかった。IPSがないことだけで正常終了とは判定しない。

| 観測 | 判定と対応 |
| --- | --- |
| scannerのSIGABRT | 旧productionコードのテスト用abort分岐と一致した。分岐を削除し、私有childの停止で隔離を試験する方式へ変更した（T83） |
| Vitalの90秒close待ち | 子プロセスのGPU終了待ちを再現した。本体は応答を続けた。保持した画面を非表示にする方式へ変更した |
| Nodeのheap OOM | Viteの停止と一致した。target監視の除外後に全UIテストが成功したが、単独原因は未証明である |
| helper 14件のCODESIGNING Invalid Page | vendor例外とは区別する。旧bundle上書きとの因果関係は未証明である |
| Jetsam・disk-writes report | reason付きkill対象はFloatではなく、disk-writesはAction noneだった。本体クラッシュの件数に含めない |

### 残る実機・互換性の確認

ベンダー画面の表示、open・close、故障復旧は確認したが、CUAからAccessory helperの操作面を取得できず、ノブ・プリセット・resizeを実操作できなかった。汎用UIの現在値がSDK由来であることの独立検証も残る。metadataの既定値から現在値を推測する修正は行っていない。

実デバイス録音、実MIDI入力、ネイティブloop操作、クラッシュ後のGUI復旧選択、隠した画面の他VST3でのメモリー負荷は未確認である。状態復元や終了が逐次処理となる経路、カタログの大量列挙、通知キューのoverflow時のUXも追加計測が必要になる。

リアルタイム優先度だけを上げる案は採用していない。Apple Audio Workgroupsを利用するには、デバイスのworkgroup、プロセス間の伝達、補助スレッドの適格性、停止中・offline処理の分離を確認する必要がある。先に子の処理時間とOSの起床遅延を分けて測定する方針を維持する。

## 自動テストと品質ゲート

実GUI検証を終えたv40時点の結果は次のとおりである。以後のCI修正は次節に記載する。ignored・skipは成功件数に含めない。

| コマンド・試験 | 結果 | 証拠 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | 成功 | `fmt-v40.log` |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 | `clippy-v40.log` |
| `cargo test --workspace` | 945件成功、13件ignored、102 suites、exit 0 | `workspace-v40.log` |
| `npm ci` / `npm run build` | 成功 | `npm-ci-v40.log` / `frontend-build-v40.log` |
| `npm test` | Vitest 52 files・516件、Node 9件成功 | `frontend-tests-v40.log` |
| `npx playwright test --workers=1` | 45件成功。同じ最終UIソースで実行 | `frontend-v37-browser-final.log` |
| `scripts/agent_accept.sh --bin-dir target/release` | 成功。peak 0.5、50,176フレーム、discontinuities 0 | `agent-accept-v40.log` |
| `scripts/plugin_degrade_matrix.sh --bin-dir target/release` | 15組合せ成功 | `plugin-degrade-v40.log` |

Miriは`cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`で1件成功した（`miri-v35-final.log`）。ゴールデンWAVの`golden_render_0082`はPR作成前にも再実行して3件成功し、goldenは更新していない（`golden-pr-final.log`）。trainingのpytestは11件成功、1件skipだった（`training-v31-final.log`）。v40時点ではMiri・trainingの実行後に、それぞれの対象ソースは変更していなかった。CIの互換性修正ではengineを変更したため、Miriを再実行する。trainingのローカルPythonは3.13.5で、CIの3.12とは異なる。

途中の失敗には、修正前の製品不具合とfixtureの誤りがある。HTTP Undoのfixtureは、実際の逆操作に必要な破壊的操作の承認を欠いていた。ExecuteSafeでの拒否と無変更を確認した後、明示承認でUndoを試験する形へ修正した。ブラウザーのsticky ruler試験は既存の5 px insetを0と仮定していたため、製品を変更せず期待値を訂正し、全45件を再実行した。

WKWebViewのevent-loss E2Eは、保存状態からの再同期が欠落再現を迂回していた。テスト用の欠落区間でruntime refreshも抑止し、復帰時にauthoritative snapshotへ収束する試験へ修正した。新しいテスト用ビルドで4件が成功した（`e2e-v35.log`）。終了後にWebDriverのcleanup warningはあったが、app・driver・wdioの残留はなかった。製品ビルドにはe2e featureを有効化していない。

本書のローカル検証終了時点では、GitHub Actionsは未実行だった。push・PR後のCI結果はPRのチェックで確認する。

## PR作成後のCI修正

[PR #17](https://github.com/ALG-SIT/floatAIDAW/pull/17)のCIで、非対応OSの定義漏れ、Linuxのwatcher fixture、Rustのバージョン差による失敗が見つかった。次の修正を追加した。v40のビルドハッシュと実GUI測定は、これらの修正前の証拠として保持する。

### 非macOSの画面API

ネイティブ画面のshow・hideがmacOS側にしかなく、LinuxとWindowsでコンパイルできなかった。非対応OSでは明示的にエラーを返す定義を追加し、表示・非表示・focus・resizeを成功扱いにしない回帰テストを追加した。show・hideのmacOS実装は変更していない。

修正後のCIでは、macOS・Windowsのビルド、LinuxのMiri、headless受け入れ、ブラウザー操作が成功した。非対応OS用のRust回帰は、Linuxのworkspaceテストで確認する。

Linuxのstrict Clippyでは、macOS専用の計測変数と、非macOSで破棄処理を持たない型への明示的なdropも指摘された。計測変数をmacOS側に限定し、ウィンドウの保持スロットから取り出した値を終了スコープで破棄する形へ整理した。macOSのview切離し→window破棄の順序は維持する。対象sandboxのテストと、Rust 1.99のworkspace strict Clippyは成功した（`tests-platform-lifecycle-pr-final.log`、`clippy-platform-workspace-pr-final.log`）。

プロジェクト切り替えの編集ゲート型も、使用するmacOS側だけでimportする。ネイティブ画面の引き継ぎメソッドはmacOSとテストでコンパイルし、Linuxでも受付済みの画面操作を待つ回帰テストを維持する。非対応OSの製品ビルドで未使用になる定義を警告抑制で残さない。

修正後のdesktop strict Clippyとlibテスト126件は成功した（`clippy-desktop-handoff-final.log`、`tests-desktop-handoff-final.log`）。Linux側の確認はPRの最新CI結果を参照する。

### Linuxのファイル監視fixture

watcherのready通知が、個々のファイルの登録より先に届いていた。テストがその直後にファイルを書き換えると、監視前の初期内容として読み込まれ、変更通知が発生しなかった。300 msの固定待機を通知待ちへ変えるだけでは、この問題は解消しなかった。

Linuxコンテナで監視対象一覧が空の状態を再現し、対象ファイルの登録を待ってから内容を変更するfixtureへ修正した。targetの除外は監視対象一覧でも検査する。除外設定を外した対照試験は失敗し、修正後のLinuxコンテナとCIではVitest 516件が成功した。製品の性能閾値やテスト全体のtimeoutは変更していない。

証拠は`linux-watcher-diagnostics.log`、`linux-watcher-after-registration.log`、`linux-watcher-without-exclusion.log`、`linux-vitest-pr-final.log`にある。

### Rust 1.99との互換性

ローカル既定のRustは1.90、CIは1.99だった。まず非対応OS用テストのassertを、両バージョンのRustfmtで受け入れられる形式へ修正した。

Rust 1.99のClippyでは、今回追加した`fetch_update`の非推奨化と、固定長スライスを`as_chunks`で扱う指摘も検出した。最低対応Rust 1.89を変更せず、原子的更新は従来と同じメモリー順序のCASループへ置き換えた。Playと状態取得が競合しても予約の所有者が一つになる回帰を追加した。固定長スライスは既存の対応版で利用できるAPIを使い、入力や判定値を変えていない。

| 修正後の確認 | 結果 | 証拠 |
| --- | --- | --- |
| Rust 1.90・1.99のfmt | 両方成功 | `fmt-rust190-cas-final.log`、`fmt-rust199-cas-final.log` |
| Rust 1.99のworkspace strict Clippy | 成功 | `clippy-platform-workspace-pr-final.log` |
| engine全体 | 242件成功、4件ignored | `engine-cas-msrv-compatible.log` |
| スライス修正後のplayback_phase0 | 81件成功、2件ignored。engine全体の結果と重複するため加算しない | `playback-cas-final.log` |
| Miri shared_cell gateの再実行 | 1件成功 | `miri-cas-final.log` |
| frontend build・全テスト | build成功、Vitest 516件・Node 9件成功 | `frontend-build-pr-watcher-final.log`、`frontend-tests-pr-watcher-final.log` |

transportの8テストは、実ソースを単独でコンパイルし、Rust 1.90・1.99の両方でも成功した。単独コンパイルには、他モジュールから使われるメソッドのdead-code warningがあり、workspaceのstrict Clippyとは別の確認である。証拠は`transport-cas-rust190.log`と`transport-cas-rust199.log`にある。

これらの修正後のGitHub Actions結果は、PRのチェックを参照する。警告の抑制、品質ゲートの無効化、最低対応バージョンの引き上げは行っていない。

### テスト終了時のグラフ解放

Linuxのworkspaceテストでは、sandboxのメモリーロックが上限に達して失敗した。追加したruntime・serviceテストの一部が明示的なshutdownを呼ばずに終了していた。basedropはCollectorの単純なdropでは割り当てを解放しないため、ロック済みの共有メモリーが次のテストまで残っていた。

テストを製品と同じ終了順序へ修正し、RT processorを先に破棄してからruntime・serviceをshutdownする。メモリーロックを外したり、CIの上限を引き上げたりする変更は行わない。ローカルでも`ulimit -l 8192`で失敗を再現し、修正後は同じ8 MiB制限でengineのlibテスト99件が成功した（`engine-fixture-memlock8m.log`、`engine-fixture-memlock8m-final.log`）。同じ制限でengine全体も242件成功・4件ignoredとなり、Rust 1.99の対象strict Clippyも成功した（`engine-fixture-memlock8m-all.log`、`clippy-engine-fixture-shutdown-final.log`）。

## 独立レビューの範囲

Gemini 3.8 Flash、Muse Spark 1.3 Contributor、Lunaの候補は、Coordinatorが実コードと試験で採否を確認した。Claude Code Opus 5.5とSonnet 5.5による途中版のソースレビューも行い、Opusの一部セッションでは実Float画面の独立撮影を確認した。独立撮影の成功を入力操作の成功とは扱わない。

最終追加レビューのOpus・Sonnet CLIはsession limitで実行できなかった（`opus-v36-static-review.md`、`sonnet-v39-static-review.md`）。途中版のレビュー結果を、最終ソースのレビュー完了とは記さない。

撤回した候補には、既存の初回pollを不具合とする指摘、実装済みpreview rollbackの見落とし、後から適用されるCSS寸法の見落としがある。これらは修正件数に含めない。提案だけの断定や、条件の異なる測定値も最終結果の根拠には採用していない。
