# Windows開発起動の外部プラグイン復旧

## 調査結果

ベースは`cf12c8c`、Windows 11、Rust 1.97 MSVC。開始時のworktreeはcleanだった。
直近のClaude ACPトレース`6d8fa6e5-ebe8-4c7d-91d5-a7e0a0dc0547`を確認した。
Groove Agent SE、HALion Sonic、Massive X、Yamaha Compressorの4インスタンスに
`plugin_instantiate_failed`があり、Groove Agent SEの表示要求には`kind=generic`が返っていた。
トレースの制作内容や個別楽曲の記録は本報告へ転記しない。

`target/debug`には本体だけがあり、`float-plugin-host.exe`と`float-vst3-scanner.exe`がなかった。
VST3 SDKは`external/vst3sdk`にあり、ビルド出力もSDK bridge有効を示していた。
同じdebug profileのホストを指定した`plugin_editor_probe`は、修正前に`os error 2`で失敗した。
梱包用`src-tauri/binaries`のtarget suffix付きsidecarは、開発用ホスト探索の対象ではない。

READMEの通常起動手順`npm run tauri dev`は、従来Viteと本体だけをビルドしていた。
`beforeDevCommand`でホストとスキャナーをビルドしてからViteを起動するよう変更した。
補助ビルド失敗は起動失敗として伝播し、`--release`相当のhook環境にも従う。
直接Cargoから起動する場合の準備は`docs/ai/agent_verification_guide.md`のとおり。

## 表示失敗とトラックプリセット

表示要求は、実行中のhealthがunavailable、crashed、intentionally_closedならエラーを返す。
利用可能なプロセッサーがベンダーviewを持たない場合の汎用エディターと、内蔵deviceの表示は維持する。
UI、Automation RPC、Partnerは同じ表示処理を使う。新しいコマンドや権限は追加していない。

別トラックの外部音源が欠損すると、内蔵音源だけのトラックプリセットまで保存できなかった。
既存のcross-projectテストに無関係な欠損VST3を加えると、修正前は`NotAvailable`で失敗した。
保存対象と到達可能なsend busがすべて内蔵deviceなら、保存済みsnapshotだけで音色を再現できるため、
他トラックのvendor state取得失敗による拒否を行わない。
対象またはsend busに外部プラグインがある場合は、引き続き完全なstate取得を必要とする。
project保存全体のincomplete表示やrevision検査、CommandBus、Undoの境界は変更していない。

## 実機確認

修正後の本体、CLI、SDKありホスト、スキャナーを`tmp/plugin-recovery-20261021/bin/`へコピーし、
独立した設定と新規プロジェクトでGUIを起動した。Null backend、48 kHz。利用者のプロジェクトは変更していない。
各プラグインを公開`apply_batch`で追加し、`open_plugin_editor`、
`agent_call(get_plugin_editor_snapshot)`、`close_plugin_editor`を実行した。

| 製品 | 表示応答 | 保存した実画面 |
| --- | --- | --- |
| Groove Agent SE | native、computer_use available | `gui/Groove-Agent-SE.png` |
| HALion Sonic | native、computer_use available | `gui/HALion-Sonic.png` |
| Massive X | native、computer_use available | `gui/Massive-X.png` |
| Yamaha Compressor | native、computer_use available | `gui/Yamaha-Compressor.png` |

画像は`tmp/plugin-recovery-20261021/`配下。Groove Agent SEとHALion Sonicは空の音源スロットを表示した。
表示確認だけでプリセット読み込み・発音の成功とは扱わない。
欠損VST3を追加した後の表示要求はエラーとなり、別トラックの内蔵音源プリセット保存は成功した。
詳細は`gui/acceptance.json`。重いworkspaceコンパイルと同時の検証でunderrunが増えているため、
この実行をリアルタイム性能の合格判定には使わない。

単体`plugin_editor_probe`でもMassive XとGroove Agent SEのopen/close/reopenを確認したが、
終了時に500 msの期限内に終了できず強制終了された。この単体probeは全体成功とは扱わない。

独立した単一音源のGUIプロジェクトでは、以前の検証用VST3 presetを設定ディレクトリへコピーしてから
`list_plugin_presets`、`load_plugin_preset`、再表示、画像取得を実行した。
Massive XのヘッダーはAnxious Arpへ戻り、マクロ名も復元された。
`analyze_audio`のtrack指定で4秒・192,000 framesを解析し、−17.3318 LUFS、−5.5202 dBTP、
clipping/silence区間なしを確認した。`plugin_load_readiness_unverified`は残る。
証拠は`gui-audio/Massive-X-restored.png`と`gui-audio/acceptance.json`。
同時に実行したマスターcaptureはpeak 0.490816、RMS 0.050853、non-finite 0だったが、
dropped samples 111,104があり、リアルタイム性能は不合格である。

ビルドとworkspaceテストの終了後、同じ検証用バイナリと同じpresetを使う別の新規GUIプロジェクトで再確認した。
約3秒のマスター出力は146,944 frames、peak 0.476045、RMS 0.100344、non-finite 0、
dropped samples 0、silent frames 0。4秒のオフライン解析は−17.1778 LUFS、−5.5860 dBTPだった。
`gui-audio-rest/acceptance.json`と`master.wav`に保存した。
最終healthはavailable、lifetime underrunsは5。xrun／underrunの区間差分を測った性能gateではない。

## 品質ゲート

- `npm ci`、`npm run build`: 成功。
- `npm test`: Vitest 90ファイル・885テスト、Node 22テスト成功。
- `cargo fmt --all -- --check`: 成功。
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `cargo test -p float-desktop --lib plugin_editors::tests -- --test-threads=1`: 関連29テスト成功。
- `cargo test -p float-desktop --lib agent_track_presets::tests -- --test-threads=1`: 6テスト成功。
- `training_venv/Scripts/python.exe -m pytest training`: 11 passed、1 skipped。
- `cargo test --workspace -j 2`: 成功。最初の既定並列数のビルドは24本のrustc/linkにより
  空き物理メモリが約0.8 GiBまで減ったため停止し、並列数2で再実行した。
  `training_venv/Scripts`をPATHへ追加してONNX fixture生成環境を使用した。
- `npm run dev:tauri`: 実際にSDKありhelper/scannerをビルドした後、Viteが1420で起動することを確認。

PR #47のhead `36572a58063c24b21ec98068e753f3ac4ada2ef0`に対するActions run
`39459859565`は、支払い失敗またはspending limitについてのannotationにより全ジョブが開始前に失敗した。
実装やテストの失敗ログは生成されていない。CI成功として扱わず、Draftを維持する。

Windowsの配布インストーラー、物理オーディオ機器、ASIO、他OS、長時間連続動作は本検証の対象外。
