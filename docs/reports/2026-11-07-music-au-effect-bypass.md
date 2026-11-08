# MusicのAU effectバイパス

Musicの通常の`SetEffectEnabled`で、準備済みAU effectをactive → bypass → activeへ切り替える。Apple LowPass（`au:aufx:lpas:appl`）を実際の子プロセスで検証した。

## 実装

AUの受け入れ時、保持済みinstanceの再利用時、semantic graphの構築時に同じ能力検証を行う。隔離された子プロセス、準備時から一定のlatency、stereo main element zero、sidechainなしという既存条件を維持する。instrumentのバイパスは`bypassed AU instrument`で明示的に拒否する。Apple DLSの通常の演奏・保存・再読込は継続して利用できる。

AU effectは既存の`SandboxGain`と共有foreign stageを使う。バイパス中もwet処理を進め、同じ遅延量のdryを出力する。再有効化時は同じDSP、stage/FIFO、dry delay、rendering state leaseを保持する。新しいhost、metadata、instrument bypass、foreign-cycle qualificationは追加しない。

## 検証

- public `EngineService`でのApple LowPassバイパス拒否を変更前に再現した。
- 実際のLowPass、cutoff parameter ID `0`＝500 Hz、48 kHz、128-frame callbackで、wetとdryの差、latency補償したdryとの一致、再有効化後の非ゼロwetを検証した。Undo/Redo、cursor/parameter保持、不正AUを含む混合batchの原子的拒否とhistory保持も検証した。
- bypass状態でopaque AU stateを保存し、shutdown後にdiskから読み直した。再読込後のdry全PCMと、最初のlive seek前に再有効化した際の演奏を検証した。
- native LowPassのDSP、stage/FIFO、dry delay、leaseの同一性をassertした。callbackのallocation/free違反数は0。
- 既存protocol childをAU admissionにも通す。同じテストでraw latency 0/37/257の連続切替、保存・再読込、Undo/Redo、post-instrument note継続を検証する。raw latency 4113ではactive/bypass両方の全8192-frame PCMを比較する。257-frame latencyのowned childを停止し、callbackが100 ms以内に戻り、adoption待機中のcursorを保ち、再開後にstale PCMを出さないことを検証する。
- 同じprotocolテストをVST3でも実行し、既存経路の回帰を確認する。

Apple LowPassはMIDI入力を持たない。このnative検証にMIDI受信effectやSDK gainの仮想的な音量モデルは使わない。既存の`accepts_midi`に基づく配送と、バイパス中もforeign処理を続ける経路を維持する。protocolのpost-instrument検証と、MIDI受信native AU effectの個別qualificationは区別する。

## 境界

既存のunsupported layoutとdynamic latencyの拒否を維持する。GUI操作・実オーディオdevice・Music既定化のwhole-campaign gateは統合側の対象である。今回の試験はNullBackend/engine callbackとowned native AU childを対象とする。

実行ログ、即時exit、各実行時の変更ファイルSHA-256は外部の`engine/au-bypass` evidenceへ保存する。失敗した試行と0件のfilter試行も残す。AU parameterのcatalog/flags/event seamとforeign-cycle stage clock/FIFOは別担当の範囲に保つ。
