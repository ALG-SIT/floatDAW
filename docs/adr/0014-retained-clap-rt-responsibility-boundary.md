# ADR-0014: 保持したCLAP プロセッサーのRT責任境界

- 状態: 採用
- 日付: 2026-06-15
- 担当: Float DAWの保守担当者

## 背景

`CompiledGraph`は動的にロードした`clack-host` プロセッサーを保持し、各audio blockで実行する。CLAPは第三者コードをaudio スレッドで実行できるため、任意のプラグインがメモリ確保、ロック、I/O、syscallを行わないことをFloat DAWは保証できない。

## 決定

`float-clap-host-adapter`が、動的ライブラリentry、インスタンス、activate済みaudio プロセッサー、事前確保したaudio バッファーとイベント バッファーを所有する。service側で記述子検索、状態 読み込み、パラメーター flush、レイテンシー 問い合わせ、activateを行う。audio-processing スレッドではstart、process、stopを行う。RT グラフは固定バッファーを使い、順序付き`BlockEvent`をCLAP パラメーター イベントへ変換する。

Floatが管理するhost glueと同梱のFloat EQ/compressor CLAP実装は、コールバック内でメモリ確保、ロック、I/O、明示的なsyscallを行わない。アダプターは単一コールバックであることと、再入しないことをassertする。状態 読み込みとライフサイクル遷移はRT外で行い、グラフ publicationとbasedrop retirementでプロセッサーを置き換える。

Float DAWはCLAPのmain-thread/audio-threadおよびactivate/processのライフサイクル契約を守る。第三者プラグインのRT動作は保証しない。第三者コードのcrashと資源の隔離はPhase 4のsandboxで扱う。

## 理由

Float DAWが制御できるhost側処理のRT条件を明確にし、制御できない第三者プロセッサーの動作保証と区別する。

## 影響

- 保持したプロセッサーはグラフから直接参照し、RT中にregistry検索を行わない。
- 外部processの失敗時には、事前コピーしたdry blockを維持する。
- instantiate、状態、パラメーターの失敗は、グラフ公開前に型付きのdegraded-preview警告として返す。
- メモリ確保 gateが保証するのはFloat glueと同梱CLAPであり、任意の第三者binaryではない。
