# ADR-0103: 外部プラグインを有効化する前にネイティブ offline modeを選ぶ

- Status: Accepted design; native audio acceptance in progress
- Date: 2026-10-04

## 背景

ファイル書き出しはオーディオデバイスのクロックより速くレンダリングする。一方、VST3アダプターは`ProcessSetup`と`ProcessData`の両方で`kRealtime`を指定し、Audio Unitアダプターは`kAudioUnitProperty_OfflineRender`を要求していなかった。そのため、ストリーミング音源が高速書き出し中もリアルタイム処理を前提にディスクから読み込む可能性がある。サンドボックスのコールバック成功やノートオン直後の発音だけでは、MIDIのノートオフまで全発音が続いた証拠にならない。

ADR-0102のcontrol-thread resetとwarmup整列後もKontakt Stringsの最後のheld chordが大きく欠落した。processing modeの誤りはhost契約上の問題として確認済みだが、音声欠落との因果はvendor レンダリング evidenceで別に検証する。

## 決定

ファイル レンダリング グラフをoffline専用compiler/poolで構築する。live playbackのrealtime既定値を維持し、active realtime componentの途中変更ではなくsandbox child起動optionでネイティブ modeを指定する。

VST3はcomponent activation前の`setupProcessing`で`kOffline`を設定し、全`ProcessData`でも同じmodeを渡す。既存のpublic realtime loading パスとの互換性を保ち、`kPrefetch`を使わず、新しいsetup operationなしにmodeを変更しない。

AUは`AudioUnitInitialize`前にglobal 範囲、element 0へwritable `UInt32(1)`として`kAudioUnitProperty_OfflineRender`を要求し、readbackで確認する。realtime、offline確認済み、unsupported/unconfirmed offlineを明確に区別する。readback未確認ならrealtimeを再要求し、予期しないproperty query/set 失敗では初期化に失敗する。

書き出しでは、処理対象のAUが非対応なら`plugin_offline_render_unsupported`、対応を確認できなければ`plugin_offline_render_mode_unverified`を、`plugin_load_readiness_unverified`と同じく`readiness_notes`にインスタンスID付きで返す。子を再利用しても、グラフを組み直しても同じ扱いとする。これらの注記だけでは書き出しを劣化扱いにしない。処理モードの注記は試聴や分析の警告には含めず、`measure_mix`の測定を妨げない。

ADR-0102の「リセット後に安定するまで待つ」手順を維持する。処理は非RTの初期化・制御コードで行い、デバイスコールバックの待機、メモリ確保、ロック、ファイルアクセスを追加しない。プラグインの状態、楽器、プロジェクトスキーマ、共有メモリ配置は変更しない。

## 影響と制約

オフライン処理を拒否するベンダーでは、準備に失敗するか、Audio Unitの代替処理を注記する。リアルタイム処理への代替は、高速なファイル書き出しの安全性を保証しない。ノートを保持する区間を含む音源の音声と独立したレンダリング結果を確認する。確認できない場合は、別途検証済みのリアルタイムレンダリングを使う。ネイティブ処理モードの確認とサンプルライブラリの準備は別の問題である。モードの読み戻しや、一定速度で行う無音のウォームアップでは非同期読み込みの完了を証明できないため、`plugin_load_readiness_unverified`を維持する。

## 検証

アダプターのテストでは、VST3のsetupとdataのモード一致、子プロセス引数の解析、リアルタイム処理の既定値、コンパイラーの分離、Audio Unitのプロパティ結果と書き出しへの注記の伝播を確認する。実機のKontakt Audio Unitコンポーネントは48 kHz、128フレームの容量でオフライン処理プロパティを受け入れ、読み戻しにも成功した。この初期化試験ではプリセットを読み込まず、ノートもレンダリングしていない。ネイティブ音源のレンダリング比較とデモの最終受け入れは内部の検証で確認した。
