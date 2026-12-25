# ADR-0111: 外部プラグインの音色を画面を開かずに読み込む

- Status: Accepted
- Date: 2026-10-12

## 背景

AIパートナーと外部Agentは、外部プラグイン（VST3、AU）を音源として挿せる。しかし、音色を選ぶ手段がなかった。Massive XやKontaktは既定の状態のまま挿さり、Kontakt、Komplete Kontrol、Battery 4は音色が空なので鳴らない。外部プラグインのパラメータは名前で設定できず、音色はプラグインの画面でしか選べなかった。

プラグインの状態は、VST3では`IComponent::getState`のバイト列であり、本アプリは[ADR-0031](0031-vst3-ibstream-state-blobs.md)によってそれを内容のハッシュで保存し、`LoadPluginPreset`で復元する。音色のファイルから同じ形式の状態を取り出せれば、画面を開かずに音色を変えられる。

## 決定

外部プラグインの音色を、共通operationの`list_plugin_presets`、`load_plugin_preset`、`save_plugin_preset`で扱う。内部Partnerも外部のMCP Agentも同じ操作を使う。

### 音色の出どころ

| 出どころ | ファイル | 状態の取り出し方 |
| --- | --- | --- |
| NKSプリセット | `.nksf`、`.nksfx` | RIFF `NIKS`の`PCHK`チャンクから先頭4バイト（版）を除いた残り。下記のNI製品は状態の外枠を補う |
| VST3プリセット | `.vstpreset` | `Comp`チャンク |
| 保存した音色 | アプリのデータディレクトリの`sound-library/<プラグイン名>/<名前>.vstpreset` | `Comp`チャンク |

NKSはNative Instrumentsのプリセット形式で、UJAM、Universal Audio、iZotope、Wavesなども使う。どのプラグイン向けかは`PLID`チャンクで分かる。`VST3.uid`があればVST3のクラスIDとして照合する。VST2のID（`VST.magic`）だけの場合は、VST3のクラスIDが「`VST`、IDの4バイト、名前の先頭」で始まる規則で照合する（Massive Xは`VSTNi$Hmassive x`）。状態はVST3版へ読み込む。AU版は状態の形式が異なるので対象にしない。

### NIのエフェクト用NKS（#224）

Raum（`Ni$Q`）、Bite（`Ni$M`）、Freak（`Ni$N`）、Dirt（`Ni$L`）、Flair（`Ni$K`）、Choral（`Ni$I`）、Phasis（`Ni$J`）のVST3は、`parameters`だけのMessagePackを渡しても成功を返し、設定を変えない。製品名ではなく、`VST.magic`または対応するVST3クラスIDの先頭で判定する。他製品（Massive Xなど）と、既に対象製品の外枠がある状態はそのまま渡す。

この7製品では、`PCHK`の版を除いた後、空でない`parameters`マップと各項目の`value`（数値または真偽値）を検査する。既に外枠があれば、製品IDだけでなく、キャッシュとコントローラーのマップ、選択番号、設定値があることも確認する。デコード対象は1 MiB以下に限り、末尾は余分なバイトなしかゼロ1バイトだけを認める。不正な場合はblobの保存とコマンドの発行より前に固定文のエラーを返す。

外枠は製品の4バイトIDと版番号2（ともにリトルエンディアン）、MessagePackの`preset_state.component`に元のマップを入れたもの、終端のゼロ1バイトで構成する。数値は再符号化しない。`preset_state.component`だけでは反映されなかったため、プラグインが保存する空のスロットと同じメタデータを使い、`cached_preset_state`を空、`selected_preset_cache`を0、`controller_maps`を空のマップにする。別の音色のキャッシュ、ファイルパス、コントローラー割り当ては引き継がない。

macOSで7製品の付属プリセット507件をこの形式でVST3へ渡し、取得し直した状態に元の全項目が含まれ、値が一致することを確認した（項目名の英字の大小は区別せず、絶対誤差は1e-6以下）。

保存済みのプロジェクトは自動移行しない。旧版で実際に鳴っていた音を前提に仕上げた曲が、開くだけで変わるのを避けるためである。プリセットの設定を反映したい場合は、その音色を選び直して曲を保存する。

### 走査と索引

プリセットのファイルは、次のフォルダから探す。

- `/Library/Application Support`、`/Applications/Waves/Data`
- `/Library/Audio/Presets`、`~/Library/Audio/Presets`
- `~/Library/Application Support/Native Instruments`、`~/Documents/Native Instruments`
- Native Instrumentsの製品が登録したライブラリのフォルダ（`com.native-instruments.*.plist`の`ContentDir`）
- 保存した音色のフォルダ

NKSは、メタデータの`NISI`（名前、バンク、種類、性格）と`PLID`だけを読み、`PCHK`の手前で止める。読んだヘッダは`plugin-preset-index.json`へ保存し、大きさと更新時刻が同じファイルは読み直さない。プロセス内では10分間再利用し、音色を保存したときは走査し直す。この環境では約1万件の索引を2.5秒で作れた。

### 読み込み

`load_plugin_preset`は、プリセットの対象とインスタンスのプラグインが一致することを確かめ、状態をプロジェクトのblobへ保存し、`LoadPluginPreset`を1回のコミットで適用する。期待するrevisionで囲い、Undo1回で戻せる。既存のパラメータの上書きは消し、プリセットどおりの音にする。内部Partnerでは、revisionをハーネスが決める（`load_factory_instrument`と同じ扱い）。

NKSのチャンクは、宣言された長さが64 MB以下で、パディングを含めてファイルの残りに収まることを、メモリを確保する前に確かめる。保存と読み込みの失敗は固定のエラー文で返し、ローカルのパスをモデルへ送らない。

古いプロジェクトがVST3をバンドルのパスで記録している場合は、カタログで同じバンドルのクラスIDを引いてから、音色の照合と保存を行う。候補がない場合や複数ある場合は操作を拒否する。

### Kontaktなどのサンプラー

Kontaktのライブラリの`.nki`は、本体が暗号化されている。Kontaktの状態も同じ形式で、楽器を含む部分は暗号化される。暗号を解いて状態を組み立てる方式は採らない。Kontaktの音色は、Kontakt自身が作った状態だけを再利用する。

- 利用者がプラグインの画面で一度楽器を選んだ後、`save_plugin_preset`で名前を付けて保存する。保存した音色は、以後どのプロジェクトでも画面を開かずに読み込める。
- `save_plugin_preset`は保存済みの音色を上書きしない。同じ名前があれば拒否する。音色を消す操作は承認を要する破壊的な操作になるため、この操作には持たせない。
- `save_plugin_preset`は、`query_state`から得た`expected_revision`を必須とする。内部Partnerではハーネスが実行権限のrevisionを設定する。対象のインスタンス、VST3のクラスID、同名ファイルを検査してから、プロジェクトを保存して状態を取り込む。Serviceは取り込みを始める前と、取得した状態を反映する前にrevisionを確かめる。他の編集が入った場合は`StaleDraft`で拒否し、音色ファイルを作らない。状態参照の更新にも、呼び出したAgentの権限、actor、action、Undo groupを渡す。再生中や録音中で取り込みが保留された場合と、取り込みが不完全だった場合は、古い状態を保存しないよう失敗させる。
- 他のアプリで保存した`.vstpreset`も、上記のフォルダにあれば使える。

`list_plugin_presets`は、サンプラーを指定した検索にこの扱いを説明する文を添える。

## 却下した案

- **`.nki`をKontaktの状態として渡す**: Kontaktは状態の形式として拒否する（`plugin_state_load_failed`）。
- **空の状態の中身を`.nki`の音源項目へ差し替える**: Kontaktは楽器として解釈するが、「コンテンツが見つからない」というモーダルの警告を出し、画面を開くまで読み込みを保留する。ヘッドレスの子プロセスでは警告が閉じられず、状態の読み込みが90秒の上限で失敗する。マルチ（`.nkm`）でも同じだった。
- **暗号化された音源を展開してマルチへ包み直す**: ベンダーの暗号を解くことになるので採らない。
- **Komplete Kontrolの状態にプリセットの場所を書く**: Komplete Kontrolの状態はboostのバイナリ形式で、空の状態にもサンプル再生機能の`.wav`の場所にも、Kontaktの楽器を指す項目はなかった。

## 影響

- Partnerは、外部音源を挿した直後に`list_plugin_presets`で音色を選び、`load_plugin_preset`で読み込む。システムプロンプトでこの手順を指示する。
- オフライン描画は、子プロセスがサンプルを読み込んでいる間は描画を待つ（[ADR-0098](0098-offline-foreign-plugin-preparation.md)の追記）。
- Massive Xは、読み込みスレッドが待機状態になった後も、オフライン描画が無音のままのことがある。リアルタイム再生では鳴る。検証では、外部プラグインの無音を`unavailable`として扱う（[ADR-0110](0110-partner-harness.md)の「検証」）。
- Draftモードでは`load_plugin_preset`を使えない。Draftの中のインスタンスはまだプロジェクトにないためである。
- VST3のスキャン結果とクラッシュ履歴は、アプリの設定フォルダに置く。OSの一時フォルダに置くと、Macの再起動で消え、プロジェクトのVST3プラグインが次のスキャンまで起動できなくなる。
- 音色を読み込んだ直後の保存が、読み込んだ状態を古い状態で上書きしないようにした（[ADR-0095](0095-plugin-state-capture-and-undo.md)の追記）。

## AUの音色保存

`save_plugin_preset`はAUとVST3に対応する。AUの保存音色も`list_plugin_presets`で探し、`load_plugin_preset`で同じAudio Unitへ読み込む。NKSやVST3のcomponent stateをAUへ変換する処理は加えない。

AUでは、プロジェクト保存と同じ制御側の処理で取得したdocument stateを、そのまま`sound-library/au-<component IDのhash>/<音色名>.floatsound`へ保存する。これはFloat用のstateコンテナーであり、Audio Unitのuser presetである`.aupreset`とは区別する。document stateをuser presetのClassInfoとして渡す方式は、復元の意味が異なるため採用しない。

ファイルは8バイトの識別子`FLTAUS01`、little-endianのmetadata長（u32）、UTF-8のJSON metadata、元のstate bytesから成る。metadataのversionは1で、完全なAU ID、音色名、BLAKE3 state hashを持つ。metadataは1 MiB、ファイル全体は64 MiBを上限にする。未知のversion、空のstate、不正なID、hash不一致を拒否する。AU IDは大文字・小文字も含めて照合し、異なるAUやVST3へ読み込まない。

既存のrevision検査、状態取り込みの保留・不完全時の拒否、同名ファイルを上書きしないatomic publication、CommandBusによる復元を引き継ぐ。保存時の完了応答には実際のbackend、state hash、preset IDを含む。保存しただけで音声previewや意味検索の準備が完了したとは扱わない。

既存の`.vstpreset`とプロジェクトschemaは変更しない。ローカルのpreset索引だけをversion 2へ更新し、古い索引は再走査して作り直す。

明示的な`LoadPluginPreset`は、保存参照が現在のprojectと同じでも対象の外部プロセッサーを作り直す。ベンダー画面で変更したopaque stateがまだprojectへ反映されていない場合でも、指定音色を確実に読み込むためである。他のインスタンスは維持する。永続化のstate captureは専用maintenance経路を使い、プロセッサーを作り直さない。復元後の画面確認では`open_plugin_editor`を再実行する。

### 2026-12-17: 編集窓の設定メニュー

macOSとWindowsの`vst3-child`とmacOSの`au-child`では、子プロセスの窓に操作部を埋め込むために`wry` 0.55（Apache-2.0 OR MIT）を直接使う。子プロセスにTauriのランタイムやアプリの権限を渡さず、OSのWebViewを使う。ホストのバイナリにはWebViewとの接続コードが増えるが、ブラウザーエンジンは同梱しない。音声コールバックではWebViewを操作しない。

macOSのAUとmacOS・WindowsのVST3では、スロットを初めて開いたときから電源と設定メニューの直下にメーカーの編集画面を表示する。製品に編集画面がない場合と、編集画面や操作部を初期化できない場合に限り、汎用画面を使う。内蔵は従来どおり共通窓を開く。どちらの画面でもタイトルは製品名であり、操作対象の識別には使わない。

音声を処理している`float-plugin-host`が編集窓を所有する。同じ`NSWindow`または親`HWND`の中に、高さ80の操作部と、AUのCocoaビューまたはVST3の`IPlugView`を並べる。設定名の直下に幅232の子WebViewを必要な高さだけ表示し、操作部は拡張しない。Escで設定名にフォーカスを戻し、外側のクリックはそのままクリック先に渡す。操作部には同梱のHTMLだけを読み込む。別のウィンドウを重ねたり、表示用の音源を作ったりしない。Agentの画面取得と入力は引き続きメーカー画面だけを対象とし、設定メニューが覆っている間は拒否する。

デスクトップは`editor_open_bar`で編集窓を開く。音声コールバックの外で`editor_bar_poll`を使って操作を受け取り、`editor_bar_sync`で表示を更新する。操作部から送れるのは、表示ごとに更新する識別子と、電源、一覧、選択、保存などの定義済みの操作だけである。デスクトップは窓、処理インスタンス、グラフ世代とリビジョンを照合し、一覧の行番号を音色IDに変換する。電源には`SetEffectEnabled`を、設定には汎用画面と同じ保存・読み込み処理を使う。操作部からの読み込みで処理インスタンスが入れ替わったら、同じスロットの新しい画面を開く。Agentとautomationからの読み込み後は、従来どおり`open_plugin_editor`で開き直す。

- 設定名から付属設定とユーザー設定を選ぶ。`plugin_editor_setting`は対象の`instance_id`、`base_revision`と`request`（`action`は`list`、`save`、`load`）を受け付ける。別窓の対象、任意のファイルパスや汎用Agent呼び出しは許可しない。
- 内蔵は公開パラメーターを保存する。音声素材、スロット割り当て、電源は含まない。別名保存とデフォルトは設定ディレクトリの`builtin-settings-v1.json`に記録する。既存のユーザー設定は同一製品・同名・保存時のIDが一致したときだけ再保存できる。付属設定は変更しない。デフォルトは明示的に呼び出し、挿入時やプロジェクト再開時に自動適用しない。
- 「パートナーの音色候補に含める」を選ぶと、`list_plugin_presets`に`{"plugin":"builtin:float.synth"}`のように完全な製品IDを渡して検索できる。`load_plugin_preset`は`instance_id`、`preset_id`、`expected_revision`を指定し、同じ製品・共有可の設定だけを呼び出す。人もPartnerも`SetEffectParam`の単一Batchで反映する。窓の比較・コピーと履歴は内蔵のパラメーターだけが対象で、履歴を戻す操作も新しいBatchになる。プロジェクト全体のUndoとは区別する。
- 外部の一覧は既存の照合済み索引に限る。専用画面のブラウザ、AU独自の付属一覧は取り込まない。外部の別名保存・デフォルト保存は停止後に行う。既存の`save_plugin_preset`と同じくプロジェクトの保存を伴い、保存した音色はPartnerにも公開される。同名上書きはしない。デフォルトとして記録するのは保存済みの音色IDだけである。汎用画面ではWebView内に、AU・VST3の統合窓では設定ディレクトリの`vst-default-<製品IDのハッシュ>`に別々に記録する。読み込みも`load_plugin_preset`同様にプロジェクトを保存する。公開パラメーターでは不透明状態を復元できないため、外部の比較、コピーと貼り付け、窓内履歴は無効にする。
