# Windows環境におけるMassive Xの読み込みとKontaktの音声の調査

検証基準コミット: `8044420`（2026-10-02 JST）

## 結論と確度

- Massive Xは、このマシン上で一律に読み込めないわけではない。手を加えていないFloatホストで、ネイティブエディタからBassy Circuitを選ぶと、最終的にスピナーが消え、実際の音声が出力された。
- 初期化、完全なステートの信頼できる取得、オフラインでの復元は未解決である。
- 以前のSDKのeditorhostによる再現は、Floatに寄与するバグがないことを示さない。同じマシンを使い、おそらく同じ継承されたWindowsアプリケーション環境で実行されたためである。
- 実験で確立されたホスト側の修正は見つからなかった。ランタイムのコード変更は残していない。
- Kontakt 8は、インストール済みのGrand Pianoを読み込み、リアルタイム出力とオフライン出力の両方で無音でない音声を出し、プロジェクトを再オープンした後も音源と音声を復元した。以前の報告でKontaktの音声は未検証とされていたが、以下の測定で置き換える。

## 測定条件と証拠の場所

- Windows 11、表示スケール150%。デバッグ用のデスクトップアプリとプラグインホストは、このワークツリーでビルドしたものを使った。スタンドアロンのフロントエンドは `float-desktop/custom-protocol` で配信し、Viteサーバーは起動していない。
- MIDIトラック1本、インストゥルメント1つ、ノート48/55/60、ベロシティ110、120 BPMで2小節。プロジェクトとキャプチャは48 kHz、ステレオ。固定レートのNullバックエンドは256フレームのコールバックで動作させた。これはエンジンとサンドボックスの実処理を検証するもので、物理オーディオデバイスでの再生は検証していない。オフラインの範囲はサンプル0〜192000。
- プロジェクトの設定はすべて `apply_batch` で行い、トランスポート、キャプチャ、保存、エディタ、終了は既存の自動化コマンドで操作した。マニフェストは直接編集していない。各実行は専用のプロジェクトフォルダと設定フォルダを使った。
- ローカルの成果物は、このワークツリーの `tmp/mx-investigation/` に置き、Gitの対象からは意図的に除外している。主なサブフォルダは `minimal`、`normal`、`after-na`、`kontakt`、`real-environment`、`normal-registration-after`、`pchk-normal`、`pchk-normal-after-na`。
- 以前の報告にあったConnectionProxyとSTAの実験は、この検証では再実行せず、採用もしていない。

## NIのインストールと環境

読み取り専用のレジストリ確認で、`HKLM\Software\Native Instruments\Massive X` に次の値があることを確認した。

- InstallDir: `C:\Program Files\Native Instruments\Massive X\`
- ContentDir: `C:\Program Files\Common Files\Native Instruments\Massive X`
- ContentVersion: 1.6.0

インストール済みのプラグインは1.7.1である。コンテンツフォルダには、`.nksf` が64件、`.mxwt` が158件、ノイズWAVが152件ある。Agonic DroneとBassy Circuitも存在する（それぞれ31,838バイトと33,336バイト）。コンテンツDBに登録されたwavetableとノイズのパスに欠落はなく、SQLiteの `quick_check` は成功した。

Native Accessは、ライブラリを確認するためだけに開いた。ツールから起動したものも、Explorer経由で通常起動したものも、Massive X 1.7.1がインストール済みと表示した。一方で、**Massive X Factory Library 1.5.6（129 MB）は「Install」と表示されたままだった**。別製品のファクトリーライブラリは未インストールだが、これは同梱の64プリセットがないことを意味しない。Install、Update、Repairのボタン、ログイン、アカウント、アクティベーション、同意、サービス、レジストリの変更は行っていない。通常のアプリ起動ではNIの製品キャッシュが更新されるため、起動自体が交絡要因になる。実行時の状態を固定した読み取り専用の記録ではない。

このデスクトップには、NIのファイルシステムの見え方が2種類ある。

| 起動コンテキスト | 実際のMassive XデータベースのView | 観測 |
| --- | --- | --- |
| デスクトップアプリから継承されたツールのサブプロセス | `%LOCALAPPDATA%\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Local\Native Instruments\Massive X\` | コンテンツDBでFactory Content 1.6.0.0が有効化されていた。スキャン完了のフォルダがあり、sound-info は216行。Bassy Circuitで音声を出力できた。 |
| Explorer親のbreakawayプロセス | `%LOCALAPPDATA%\Native Instruments\Massive X\` | 初期状態は、コンテンツDBが45,056バイトで、expansionとfolderが0件。プリセットDBは8,192バイトで、sound-infoが0行。ネイティブUIは「No results found」と読み込み中を表示し、音声は0のままだった。 |

上記の実際のファイルパスは、ディスクファイルのハンドルを複製して `GetFinalPathNameByHandle` を呼び出して取得した。環境変数から推定したものではない。`LOCALAPPDATA` は従来のAppDataフォルダを指したままで、`GetPackageFullName` は `APPMODEL_ERROR_NO_PACKAGE`（15700）を返した。そのため、どちらの確認だけでは、このファイルシステムのリダイレクトを検出できなかった。デスクトップアプリのbreakaway方針だけでは、リダイレクトされたビューが残った。親をExplorerにし、別の通常のランチャーを使うと、リダイレクトを回避できた。2つ目のランチャーは、有効なNULデバイスとログの標準ハンドルを開いた。以前に試した親の直接切り替えでは、継承ハンドルが無効で、プラグインが利用できなかった。そのときのフォールバック音声は、Massive Xの成功の証拠からは明示的に除外している。

通常の診断またはNative Accessの起動後、通常のコンテンツDBは98,304バイトに増え、有効化されたFactory Contentと、スキャン完了のフォルダがいくつか含まれていた。ただし、Wavetablesフォルダは `scanCompleted=0` のままで、小さいプリセットDBには `k_sound_info` がなかった。同じBassy Circuitのコンポーネント状態の診断も、このコンテキストではピーク0を返した。これはNIのインデックスが不整合で不完全であることを示す証拠である。ただし、原因や修復の成功を証明するものではない。

NTKDaemonServiceは稼働しており（PID 44296）、ループバックのポート5146、5563、7865で待ち受けていた。Floatのホストは5146と5563に接続しており、Kontaktは7865にも接続していた。NTKのdaemon.logには、Userinfo/KnownProductsの成功応答と、現在のログイン状態が記録されていた。以前にあったキャッシュとログインのエラーは、成功したインストールとアクティベーションより前のものである。そのため、現在のアクティベーション失敗の根拠にはならない。Native Accessの起動時にKnownProductsが更新され（320製品、297成果物）、ProductListRefreshedEventが発行された。欠けているBassy Circuitのファイルや、特定の失敗したwavetableを示すログは、同時期のエントリにはなかった。

## ホストとプロセスの比較

サンドボックスは中整合性（8192）で、Job Objectの中で動作した。リポジトリの作業ディレクトリ、継承された環境、リダイレクトされた標準ストリームを使った。読み取り専用のスレッドとコンテキストのサンプリングでは、メインループとエディタループは応答していた。ProductScanは `SleepEx` で待機し、スケジューラのスレッドは `GetQueuedCompletionStatus` で待機していた。DBスキャンのワーカーは条件変数で待機し、複数のベンダーのワーカーも待機していた。ベンダーのプライベートシンボルは利用できなかった。大きなオフセットを持つ近くのエクスポート関数名は、スタックの特定に信頼できない。したがって、これらのサンプルは特定のローダーのデッドロックを証明するものではない。Sysinternalsはインストールしていない。

一時的に、`float-vst3` を直接使う診断を実行した。この診断は、メインスレッドでプラグインを読み込んで処理し、Win32メッセージを処理し、コントローラーの通知を排出し、保持中のノートを再トリガーした。Floatサンドボックスの Job Object、MMCSSワーカー、ネイティブエディタ、プライベートなstdoutプロトコルは使っていない。診断のコードはテスト後にクレートのソースから削除した。ソースとログは、Gitの対象外のローカル成果物にのみ残している。

| 実験 | 結果と解釈 |
| --- | --- |
| 手を加えていないFloatの最小プロジェクト（初期状態） | RTは完全なゼロ。オフラインは-120 dBTP。Agonic Droneのスピナーが表示された。 |
| breakaway方針のみ | リダイレクトされたNIのDBが残った。RTのピークは0、208,384フレーム、キャプチャのドロップは0。Bassy Circuitはまだスピナーを表示していた。 |
| 正しい通常の親を持つFloatホスト | プラグインは利用可能で、192,000フレームをキャプチャした。ピークとRMSは0。オフラインは-120 dBTP。ネイティブのブラウザは空だった。アプリのコンテキストを外しても修復されなかった。 |
| Native Accessを確認する前の直接診断 | パッケージのビュー：ピーク0、675,584フレーム、restartフラグ8。通常のビュー：ピーク0、572,672フレーム、フラグ8。DLLのシャットダウン時にNI ZeroMQのアサートが発生した。 |
| ホストが所有するWSAStartupの参照 | 1回の実行ではピーク0.38668635だった。しかし、制御されたその後のWSAなしの実行でも0.45887807が出た。WSAありの実行では約1.49e-16だけだった。WSAStartupは**確立された読み込みの修正ではない**。既知のNIのシャットダウンのアサートは別の問題である。 |
| サービスのレイテンシ再起動と、フラグを保留したままの比較 | サイクルなしの実行3回は、ピークが約1.486e-16。アクティベーションサイクルありの実行3回も、約1.486e-16。信頼できる回復は確認されなかった。SDKは kLatencyChanged に対するアクティベーションのサイクルを定めている。この結果を根拠に、それを迂回しないこと。 |
| 直接のBassy Circuitのシリアライズ済みコンポーネント状態、リダイレクトされたDBに設定 | `set_state` は成功。337,152フレームを処理し、ピークは0.40533814、フラグは28。インストール済みのプリセットのペイロードは音を出せる。 |
| 通常のビューで同じ診断と状態を、通常のNative Access起動の前後で実行 | 処理フレームは657,024と626,560。どちらもピーク0、フラグ8。プロセスのコンテキストとNIの状態は、依然として重大な交絡要因である。 |

Bassyの診断は、インストール済みのNKSファイルから `PCHK` チャンクを抽出し、4バイトのNKSラッパーのバージョンを読み飛ばした後、既存のコンポーネント状態APIを呼び出した。これはローカルの読み取り専用の実験である。新しいプロダクトのインポーターではなく、独自のコンテンツを含むコミット済みのフィクスチャでもない。一般的なNKSの相互運用性は証明していない。

## Massive Xの実測

Native Accessの起動後、手を加えていない新しいFloatインスタンスは、無限のスピナーを必ずしも表示しなくなった。ただし、Agonic Droneは実質的に無音のままだった。キャプチャのピークは1.49091748e-16、RMSは1.30720160e-16。オフラインでは、全192,000フレームの範囲が無音と報告された。

ネイティブエディタでBassy Circuitを選ぶと、読み込みが完了した。プリセット名、アクティブなアニメーションが表示され、ローダーのスピナーはなかった（スクリーンショットは `tmp/mx-investigation/after-na/bassy-editor.png`）。実際のキャプチャは次のとおり。

| 操作 | フレーム数 | ピーク | RMS | キャプチャのドロップ |
| --- | ---: | ---: | ---: | ---: |
| 最初のBassy Circuitのキャプチャ | 203,520 | 0.3691367507 | 0.1063455716 | 0 |
| 保存後の続けてのキャプチャ | 156,672 | 0.3727689385 | 0.0807870775 | 0 |
| 再オープン後にBassyを選び直した場合 | 161,536 | 0.2350159883 | 0.0119152833 | 0 |

一部のライブインスタンスで、実際のプリセットの読み込みと音声が回復したことを確認した。ただし、Native Accessの更新がその原因だとは確定しない。診断結果は断続的で、起動コンテキストに依存する。

Bassyの保存では、`plugin_state_capture_incomplete=true` が記録され、`state_ref: null` が保存された。また、コールバック由来のパラメータ上書きが残った。監視プロセスが確定していない境界を拒否したため、エディタが自動で閉じることがあった。その後の `close_plugin_editor` は `plugin editor could not be closed` を返した。その後の保存でもblobは回復しなかった。そのため、再オープン時にはBassy Circuitではなく、Agonic Droneが表示された。キャプチャは実質的に無音で、ピークは1.499344e-16だった。Bassyのオフラインレンダリングも全範囲の無音を報告し、うち1回は約-315.54 dBTPのノイズフロアを含んでいた。これらはBassy blobの復元テストとして有効ではない。マニフェストにBassy blobがなかったためである。この失敗は、ホスト統合の別の課題として扱う。以前の報告で成功した、エディタを閉じた後の既定状態のキャプチャは、ライブのプリセット遷移を対象としていない。

デバッグ時の負荷は大きかった。最終のMassive Xスナップショットでは、WAVキャプチャのドロップが0だったにもかかわらず、サンドボックスのアンダーランが6,179回記録され、Nullバックエンドの再同期も多数あった。物理デバイスでのxrunフリーや性能の認定は主張しない。保存後の最初のライブスナップショットは、リビジョン56で、未保存のコールバック編集を含んでいた。後で再オープンして閉じたスナップショットは、リビジョン32だった。どちらのプロジェクトもトラックは1本だった。

## Kontaktの基準データと完全なラウンドトリップ

Kontakt 8は、スタンドアロンで起動した。ログイン、アクティベーション、同意の画面は表示されなかった。最初に、Audio and MIDI Settingsのダイアログが表示され、続けてライブラリブラウザが表示された。1,221プリセットが見えた。ダイアログのみを閉じた。ライセンス、インストール、NIのサービス設定は変更していない。Kontaktは閉じ、クリーンアップ時に残っていたシャットダウンプロセスも終了した。

Floatで使ったインストゥルメントは次のとおり。

`C:\Users\Public\Documents\Kontakt Factory Library 2 Library\Instruments\Band\2 - Acoustic Pianos\Grand Piano.nki`

Kontaktのネイティブブラウザで選んだ。読み込まれたUIには、Grand Piano/BANDと35.6 MBが表示された。欠落したコンテンツやアクティベーションのプロンプトは表示されなかった。

| 検証 | 結果 |
| --- | --- |
| 読み込み後のRTキャプチャ | 197,120フレーム。ピーク0.5516156554、RMS 0.0572332293、欠落サンプル0、非有限サンプル0。 |
| 保存後のオフラインレンダリング | 192,000フレーム。無音の区間なし。-20.33384261 LUFS、-5.16460956 dBTP。 |
| 終了後、同じプロジェクトを再オープンし、RTキャプチャ | 198,144フレーム。ピーク0.5516156554、RMS 0.0570854284、欠落サンプル0、非有限サンプル0。 |
| 再オープン後のオフラインレンダリング | 192,000フレーム。無音の区間なし。-22.16635724 LUFS、-5.43540561 dBTP。 |

再オープンしたネイティブエディタで、Grand Pianoが表示されたことを確認した（スクリーンショットは `tmp/mx-investigation/kontakt/restored-editor.png`）。保存した状態と復元した状態の参照は、同じSHA-256だった。

`e93dd614fef1d11b3c9250b635af5d52328f9d9515d2a5e3952c44f42a361b70`

キャプチャが不完全または保留のフラグはfalseで、ランタイムの状態は利用可能だった。保存前後のスナップショットでは、サンドボックスのアンダーランが107回と1回だった。復元したプロジェクトはトラックが1本で、リビジョンは2。オフラインのラウドネスは一致しなかったが、これはビット単位で完全に一致する決定性とは扱わず、そのまま報告する。最初の明示的な保存より前は、インストゥルメントの状態が空だったため、プレビューは無音だった。その事前のレンダリングは成功として数えない。

## 再現条件と検証ゲート

すべてのCargoコマンドのビルド環境は次のとおり。

`STEINBERG_VST3_SDK_DIR`に、リポジトリ内の`external\vst3sdk`を指定した。

SDKのテストでは `FLOAT_REQUIRE_VST3_SDK=1` を使った。4つの `FLOAT_VST3_*_BUNDLE` 変数は、このマシンのSDK Releaseバンドルを指した。`FLOAT_PLUGIN_HOST` は、**このワークツリーの** `target\debug\float-plugin-host.exe` を指した。

成功したもの:

- `apps/desktop` で `npm ci` の後に `npm run build`。
- `cargo build -p float-desktop -p float-plugin-sandbox -p float-plugin --bins --features float-desktop/custom-protocol`。
- `cargo fmt --all -- --check`。
- `cargo clippy --workspace --all-targets -- -D warnings`。
- `cargo test -p float-vst3 -p float-plugin-sandbox -p float-plugin -- --test-threads=1`: 134件成功、失敗0件。リリース用のマイクロベンチマーク1件（ignored）は対象外。

失敗した試行:

- フロントエンドとデスクトップの並行ビルドは、`dist` が存在する前に失敗した。順序を決めたビルドは成功した。
- テストの再ビルド中に、稼働中のホスト実行ファイルのロックに当たった。所有するランタイムを停止した後、テストは成功した。

これらの失敗した試行は、ローカルのログに残している。成功したゲートとしては数えない。

ローカルの `drive.py` は、`apply_batch`、`open_plugin_editor`、`transport_control`、`capture_start`、`capture_stop`、`save_project`、`render_preview`、`state`、`shutdown` を実行する。`FLOAT_BIN=<このワークツリー>\target\debug` を指定した例は次のとおり。

```powershell
python tmp/mx-investigation/drive.py tmp/mx-investigation/kontakt capture loaded-rt
python tmp/mx-investigation/drive.py tmp/mx-investigation/kontakt rpc save_project
python tmp/mx-investigation/drive.py tmp/mx-investigation/kontakt render saved-offline
```

GUIの実行には `float-desktop.exe --project <absolute Windows path> --non-interactive --automation --automation-http-port 0 --no-audio` を使った。標準出力と標準エラーは、実行ごとのファイルにリダイレクトし、`FLOAT_CONFIG_DIR` は分離した。UIのソースは変更していない。`npm test`、フルの `cargo test --workspace`、Miri、macOSのTauri E2E、物理デバイスのテスト、GitHub Actionsは、このドキュメントのみの変更では実行していない。pushは行っていない。

## 次に行う作業と制限

1. 通常のNative Accessで、[NIのインストール案内](https://support.native-instruments.com/support/solutions/articles/69000879981-my-massive-x-browser-is-empty)に従い、別途表示されているMassive X Factory Libraryをインストールできる。これは欠けているインストールの具体的な項目である。ただし、同梱のプリセットローダーやFloatのステートキャプチャの問題を解決するとは証明されていない。この検証ではインストールしていない。
2. Native AccessとFloatを、同じ通常のデスクトップ起動コンテキストで再テストする。NIのWavetablesスキャンが完了し、プリセットDBが埋まることを確認する。コンテキスト間でDBをコピーしたり、レジストリを編集したりしない。まだ不完全なら、NIのサポートに、バージョン、コンテンツのパス、スキャン状態の証拠、NTKのタイムスタンプを渡す。Native Accessを開くだけでは、通常の診断で出力がゼロになる問題は解消しなかった。
3. ライブプリセットの合成コールバックと、確定していないキャプチャ境界は、別に調べる。非無音のエディタインスタンスがあっても、保存されたblobが残っているとは限らない。Bassyプロジェクトの復元は、マニフェストにキャプチャ済みの参照があり、キャプチャのフラグがクリアで、再オープン後のRTとオフラインの音声が成功するまで主張しない。
4. この実行の結果を根拠に、推測でWSAの参照を追加したり、Job封じ込めを外したり、レイテンシ再起動を迂回したり、ユーザーのNI設定を変えたりしない。[SDKのレイテンシのシーケンス](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical%2BDocumentation/Workflow%2BDiagrams/Get%2BLatency%2BCall%2BSequence.html)には、deactivationとreactivationが含まれる。ベンダーのローダーの正確な根本原因は未証明であり、ホスト側の寄与は排除されていない。
