# Audio IPC v2 InputGapの停止中の再アーム

AU workerは最新の公開ブロックを処理するため、処理が遅れるとブロックを飛ばす。Audio IPC v2はこの不連続を`InputGap`として保持し、native editorと音色ライブラリのcaptureを拒否する。

capture要求時に`InputGap`があれば、停止中のtransport予約とオーディオコールバックの排他を取得する。再生、録音、seek中は再アームを拒否し、停止を求めるエラーを返す。

再アーム中はsandboxのatomic submission gateも閉じ、別のproducerからの公開を拒否する。既に公開処理が進行中なら再アームを拒否する。

engineは対象processorのtimeline note/sustain ledgerとトラックのlive note ledgerを消去する。AU workerはepoch barrier内で全16チャンネルへCC123とCC120を送り、成功時だけproducerの再基準化を許可する。この要求はAudioUnitResetを呼ばない。workerはbarrier以前の公開済みイベントを破棄し、hostは未公開の古いMIDIを破棄する。Kontaktの音色ロード中でも繰り返すcapture要求がprocessorをresetしないようにする。

hostはstream epochを更新し、再基準化の応答後に無音ブロックを一つ公開する。同じsession、epoch、sequence、render範囲を持つstatus 0のreceiptを取得してからcapture tokenを発行する。再アーム処理の期限は1.8秒、コールバック排他の取得期限は100ミリ秒とする。制御要求が競合した場合は待たずに拒否する。

Serviceキューへ入る前のlive MIDI入力とsandboxへのMIDI入力を世代番号で監視する。再アーム中に入力があればcaptureを拒否し、次の再基準化とclean receiptまでhost側のgapを保持する。Service入口の監視は全トラック共通であり、別トラックへの入力でも安全側に拒否する。

native editor supervisorはジェスチャーの確定とflush応答だけを行う。呼び出し側はflush応答を受け取ってから再アームとreceipt待ちを行う。再アームの期限切れでsupervisorやflushキューを占有しない。receipt待ちは1ミリ秒間隔で確認し、期限切れ、live MIDI到着、再生中の拒否を別のエラーで返す。

ブロックの飛ばし方、プロジェクトschema、CommandBus、Undo、権限は変更しない。VST3はこの再基準化要求に対応しておらず、captureを拒否する。

macOSのScreenCaptureKitによるeditor snapshotは、PNGが512 KiBを超える場合に失敗せず、0.85倍ずつ最大6回縮小する。座標は正規化値なので入力の対応は変わらない。Kontakt 8のブラウザ表示（1280×645）は約554 KiBになり、従来は撮影できなかった。


## 2026-10-31の検証

macOS（Mac Studio）で、同じworktreeの`CARGO_TARGET_DIR`を指定し、Cargoコマンドから`RUSTFLAGS`と`CARGO_ENCODED_RUSTFLAGS`を除いて実行した。GUIは起動していない状態で実行した。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy -p float-plugin-sandbox -p float-engine -p float-desktop --all-targets -- -D warnings` | 成功 |
| `cargo test -p float-plugin-sandbox --lib` | 216 passed、0 failed、2 ignored |
| `cargo test -p float-engine --lib` | 464 passed、3 failed、39 ignored |
| `cargo test -p float-desktop --lib` | 629 passed、0 failed、2 ignored |
| `cargo build -p float-desktop -p float-plugin-sandbox --bins` | 成功 |

float-engineの失敗3件は`graph::audio_v2_r3_transport_map_integration::planner_derived_foreign_{source,master,bus}_automation_matches_looped_stereo_content`である。`plugin_unavailable`警告で`graph.rs`のassertionに失敗する。変更前の`main`（6d2f55b）の別worktreeでも同じ3件が同じく失敗したため、この変更による回帰ではない。

### 実機での確認（devビルド、実オーディオ、使い捨ての`FLOAT_CONFIG_DIR`）

1. Apple AUSamplerとKontakt 8（AU）のeditor snapshotが成功した。変更前は`InputGap`（status 2）でcapture tokenが発行されず、常に失敗していた。
2. Kontaktはtransport停止中もunderrunが増え続け、`InputGap`が繰り返し立つ。captureのたびに再アームが走る。AudioUnitResetを伴う初版では、音色ロード中の再アームでKontaktの子プロセスが`plugin_child_exited_or_hung`になった。reset無しの現行版では、ロード中・ロード後とも`available`のままだった。
3. `plugin_editor_input`でブラウザの音色をクリックし`enter`で読み込み、`save_plugin_preset`で保存できた（`float_au_state`、474,362 bytes）。
4. 別のKontakt instanceへ`load_plugin_preset`で読み込み、snapshotで同じ音色が復元されたことを確認した。`export_audio`の結果は非無音だった（peak 0.052、RMS −39.7 dBFS、非有限値なし）。

既知の制約:

- Kontaktのブラウザから音色をドラッグする操作は、Kontakt側がmacOSの実ドラッグセッション（`NSCoreDragManager`）に入り、合成入力ではマウスアップが届かない。子プロセスのmain threadが停止し、以後のflushが失敗する。この変更とは独立した既存の制約であり、クリックと`enter`で代替できる。
- 実機確認の1セッションで、`load_plugin_preset`後に開き直したeditorのsnapshotが`sandbox process is not healthy`で失敗した。新しいセッションで同じ手順を再実行すると成功し、再現条件は特定できていない。
- VST3は再基準化要求に対応しないため、`InputGap`が立った後のcaptureは従来どおり拒否する。
