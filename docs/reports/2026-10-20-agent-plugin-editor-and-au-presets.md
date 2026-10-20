# Partnerのプラグイン画面操作とAU音色保存

## 結果

FloatのPartner内で、Claude ACPとCodex ACPがMassive Xの実画面を画像として取得し、プリセット行をクリックして、AU音色を保存できた。ベンダーの画面は別プロセスのネイティブエディターであり、DOMやパラメーター一覧を画像の代わりにしていない。

Windows用にもWindows Graphics CaptureとHWNDへの入力を実装した。共通Agent APIとMCPの契約はMacと同じである。Windows向けのコンパイル、Clippy、SDKなしでのテスト実行ファイルのリンクを確認した。Windows実機での描画・入力と、MSVC／SDKありの配布ビルドは未確認である。

## 環境と証拠

- ベースHEAD: `169353517464095bc6cf010c06c317ef5f3ed9c5`、ブランチ: `codex/partner-acp`。
- macOS 27.2、arm64、Rust 1.97。既存の未コミット変更を保持した。
- Float GUIを専用設定と専用プロジェクトで起動。Null backend、48 kHz、256 frames。オーディオ機器を開いていない。
- 実プラグイン: Massive X AU、`au:aumu:Ni$H:-NI-`。同製品のmacOS VST3でもネイティブ画像取得を確認した。
- 証拠: `tmp/plugin-agent-20261020/`。画像、JSON、音声、検証ログは生成物としてGitへ含めない。
- 無人受け入れに使った実行ファイルのSHA-256は`acceptance-binary-hashes.json`、Windowsテスト実行ファイルは`windows-test-binaries/`に保存した。

## 既存の実行例から確認した問題

既存のCodex／Claude ACPのローカルトレース3件を確認した。集計は`prior-agent-summary.json`に残す。以前の`open_plugin_editor`の成功応答は表示要求のマーカーであり、実際に画面が開いたことや、画像を見たことを保証していなかった。今回の実エージェント検証では、表示結果、画像の取得、入力、保存、復元、発音を個別に確認した。

## 修正した動作

### 表示の成功と失敗をエージェントへ返す

`open_plugin_editor`はGUIランタイムから既存のエディター処理を直接呼ぶ。従来の`editor_open_request`をReactのpollで開く方式では、表示失敗を元の呼び出しへ返せず、同じインスタンスの再表示も抑止されていた。

応答にはnative／generic、インスタンスUUIDを含む一意なタイトル、トラックとinsert位置、実際の所有PIDと実行ファイルを含める。macOSのapp bundle pathも返す。画面操作の利用可否は`computer_use`で確認できる。headlessでは表示不可を返す。

### Partner内で画像を見て入力する

`get_plugin_editor_snapshot`は最大1280px・512KiBのPNGと、`snapshot_id`、revision、画像サイズを返す。ACPへはMCPのimageブロックとして渡し、文字列化したbase64をモデルに読ませない。画像データはトレースから除外する。

`plugin_editor_input`はクリック、ドラッグ、1024バイト以内の文字入力、列挙した移動キーを受け付ける。座標は画像左上原点の0以上1未満の比率で指定する。ExecuteSafe権限に加え、インスタンス、セッション、revision、画面サイズ、120秒の有効期限、1回の使用を検査する。操作後は新しい画像を要求する。入力送信後に確認が失敗した場合は`input_dispatched`を返し、盲目的な再試行を防ぐ。

macOSは14.4以降のScreenCaptureKitで、子プロセス自身のウィンドウだけを取得する。AppKitの`cacheDisplay`ではMassive XのGPU描画が黒くなったため、この経路を採用した。フレームワークを遅延ロードし、macOS 11でアプリ全体の起動を妨げない。

Windowsは10 version 1903以降の`CreateForWindow`とD3D11フレームを使う。所有プロセスとGUIスレッドを検査し、可視枠／不可視リサイズ枠の違いとDPIを考慮してクライアント領域を切り出す。入力は所有する子HWNDと、そのウィンドウ内のフォーカスへ送る。デスクトップ全体の切り取り、グローバルカーソル移動、`SendInput`は使わない。Windows用の入力テストとSDKなしのcallbackテストをCIへ追加した。

### AUの音色を保存・検索・読み込みする

`save_plugin_preset`がAUとVST3を受け付ける。AUは既存のdocument stateを変更せず、識別子、表示名、BLAKE3整合性ハッシュを持つ`.floatsound`へ保存する。既存ファイルを上書きしない。`list_plugin_presets`のIDで同じAUコンポーネントへ読み込める。AUの識別子は大文字・小文字を区別し、VST3への誤適用を拒否する。

AUのdocument stateを`.aupreset`として解釈し直さず、VST3の既存保存形式とproject schemaを維持する。ローカルのpreset indexだけをversion 2へ更新する。破損、切り詰め、未知のversion、過大なデータは拒否する。

保存名はWindowsの禁止文字と予約デバイス名も避ける。AU自体はmacOS専用で、Windowsの音色保存にはVST3を使う。

### 同じ保存音色を確実に復元する

画面でopaque stateを変更した直後は、projectの保存参照が変更前のまま残る場合がある。同じ参照のプリセットを明示的に読み込むと、従来は変更済みのライブプロセッサーが再利用され、指定した音色へ戻らなかった。

明示的な`LoadPluginPreset`は対象の外部プロセッサーを復元し直す。他のインスタンスを維持し、永続化のmaintenance captureでは作り直さない。回帰テストは修正前に失敗し、修正後に成功した。読み込み後の画面確認には`open_plugin_editor`を再実行する。

Windowsクロスリンクでは、SDKがない場合もsandboxがC++のview callbackシンボルを直接要求する問題を検出した。callbackを`float-vst3`のAdapterへ集約し、SDKなしでは既存stubを通して拒否するよう修正した。

## 実エージェントと音声の検証

`floatctl --project P acp_request`で専用GUIへ接続し、Float MCPだけで画面を取得・操作するよう依頼した。別の端末やDesktopへ移動せず、OS操作の自動承認も追加していない。

| 接続 | 確認した動作 | 証拠 |
| --- | --- | --- |
| Claude ACP | native画面の取得、A Sun行のクリック、再取得での確認、AU保存 | `claude-computer-acceptance.json` |
| Codex ACP | A Knock KnockからA Sunへの選択、再取得での確認、AU保存 | `codex-computer-acceptance.json` |
| AU復元 | A Knock Knockへ変更後、保存済みA Sunを読み込み、画面と新しい音声を確認 | `final-au-restore-acceptance.json`、`final-different-preset.png`、`final-restored-au.png` |
| VST3画面 | Massive X VST3の実画面を1249×723pxで取得 | `native-vst3-snapshot.png` |

復元後はヘッダーとマクロ設定がA Sunへ戻った。ベンダーブラウザーの選択行は初期位置へ戻るため、ハイライトだけでロード音色を判定しない。

保存したAU stateは44,514 bytes。AUの完全なIDで検索し、`source: library`のpreset IDを得た。古いrevisionと使用済みsnapshotによる入力は拒否された。復元のコミットでrevisionは5から6へ進んだ。

復元後の4秒のオフラインレンダーは192,000 frames、−25.606 LUFS、−11.298 dBTPだった。さらに再生中のマスター出力を`floatctl capture`で取得した。

| マスター出力 | 値 |
| --- | --- |
| sample rate／channels | 48,000 Hz／2 |
| frames | 193,024 |
| peak | 0.20808259 |
| RMS | 0.04548064 |
| non-finite／dropped samples | 0／0 |
| audio-lab discontinuities | 0 |

手順は`seek 0`、`play`、`capture final-master.wav --seconds 4`、`stop`、`float-audio-lab analyze --kind full`。証拠は`final-master-capture.json`と`final-master-analysis.json`。これはNull backendからの数値確認であり、オーディオ機器からの試聴ではない。レンダーのfidelityには`plugin_load_readiness_unverified`が残るため、ベンダー固有の読み込み完了APIまで確認できたとは扱わない。

## 品質ゲート

- `cargo fmt --all -- --check`: 成功。
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功。`last-clippy.log`。
- `cargo test --workspace`: 最終ソースで成功。`last-workspace.log`。

- `npm ci`、`npm run build`、`npm test`: 成功。フロントエンド90ファイル・882テスト、sidecar 19テスト。
- `training_venv/bin/python -m pytest training`: 11 passed、1 skipped。
- AU／VST3 presetの対象テスト: 26 passed。Windowsの保存名、AU整合性、異なるコンポーネント、既存VST3形式を含む。
- 同一preset再読み込みの回帰テスト: 修正前に失敗、修正後に1 passed。
- Windows向け`cargo clippy -p float-plugin-sandbox -p float-vst3 --all-targets --target x86_64-pc-windows-gnu -- -D warnings`: 成功。
- Windows向け`cargo test -p float-plugin-sandbox -p float-vst3 --lib --no-run --target x86_64-pc-windows-gnu`: MinGWでテスト実行ファイルのリンク成功。GNUではVST3 SDKなしの経路を検査している。
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`: 1 passed。
- `scripts/agent_accept.sh`: 成功。peak 0.5、48,896 frames、discontinuities 0。
- `scripts/plugin_degrade_matrix.sh`: 15通りすべて成功。

初回のworkspace検査ではMLワーカーのIPCとSDK子プロセス起動のタイムアウトを観測した。MLの21テストとSDKの該当テストは単独再実行で成功し、最終workspace検査も全体で成功した。タイムアウト値や判定条件を緩めていない。初回ログは`final-workspace.log`と`complete-workspace.log`に残す。

WindowsのWGC画像取得テストは、対話デスクトップとD3D11があるWindowsで次を実行する。

```sh
cargo test -p float-plugin-sandbox --lib \
  native_editor::windows_computer::tests::windows_graphics_capture_produces_only_client_pixels \
  -- --exact --ignored --test-threads=1
```

Windows実機、MSVC／SDKありのビルド、オーディオ機器、Linuxのネイティブ画面操作は、このMacでの成功に含めない。

実装をGitHubの`codex/partner-acp`へpushした。実装コミットは`4d17149`（共通制作操作）と`e91ef0d`（画面操作・AU保存）である。CIの自動起動は`main`へのpushとPRに限られるため、このブランチへのpushではGitHub Actionsが起動していない。

## 公式資料との対応

[Claude Codeのcomputer use](https://code.claude.com/docs/en/computer-use)は実在し、対話CLIで利用できる。FloatのACPで公開されるツールとは別の機能である。「Claudeにはcomputer useがない」と説明しない。FloatはACPへプラグイン専用の画像取得・入力を提供する。

WindowsはMicrosoftの[CreateForWindow](https://learn.microsoft.com/en-us/windows/win32/api/windows.graphics.capture.interop/nf-windows-graphics-capture-interop-igraphicscaptureiteminterop-createforwindow)と[CreateFreeThreaded](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.direct3d11captureframepool.createfreethreaded)のAPI境界を使う。
