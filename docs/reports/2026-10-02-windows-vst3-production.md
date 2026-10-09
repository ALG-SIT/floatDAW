# Windows における VST3 の実制作検証と修正

検証環境は Windows 11 Home 10.0.26300、MSVC 14.44、Rust 1.97.1、WebView2 154、150% DPI 表示。

実機にインストール済みの VST3（Kontakt 8、Massive X、Yamaha 22種、iZotope Ozone 10 と RX 10）と、Steinberg VST3 SDK（MIT、`external/vst3sdk`）からビルドした AGain、ADelay、note-expression-synth、host-checker を使った。headless（floatctl）とネイティブ GUI（WebView2 を CDP で操作し、プラグインの窓は Win32 で撮影・操作）の両方で楽曲を組み立てた。

生成物とログは、ignored の `tmp/vst-win/` に置く。

## 開始時点の状態

Windows では VST3 SDK のブリッジがビルドされず（`build.rs` が早期 return）、すべての VST3 がスタブへ degrade していた。そのため、Windows では外部プラグインを一切使えなかった。

## 発見した問題と修正

| # | 問題（再現条件） | 原因 | 修正 |
|---|---|---|---|
| 1 | Windows で VST3 が一切ロードされない | ブリッジに Win32 のローダーがない | `LoadLibraryExW`（バンドルの `Contents/x86_64-win` と旧単体 DLL）、UTF-8 から UTF-16 への変換、`InitDll`/`ExitDll`、`ole32` のリンク、MSVC 向けの `<cmath>` |
| 2 | Kontakt 8 のスキャン後にスキャナが exit 127 で終了 | `ExitDll` を呼ばずに終了していた | モジュール解放時に `ExitDll` を対で呼ぶ |
| 3 | Massive X が完全なスキャン結果を返した後、exit 21 となり**永久にブラックリスト化** | 終了時の `DLL_PROCESS_DETACH` で NI の ZeroMQ が assert する | flush の後に `TerminateProcess` で終了する（スキャナと子ホスト） |
| 4 | Massive X がノートに反応しない | 子プロセスのメインスレッドで Win32 メッセージを処理していない | メインループと待機中に `PeekMessage` でポンプし、コマンド待ちを `MsgWaitForMultipleObjectsEx` にする |
| 5 | DAW が異常終了した後も子ホストが残る | Windows に親の終了を検知する仕組みがない | 全子プロセスを kill-on-close の Job Object に登録する（回帰テストあり） |
| 6 | プラグインの stdout がプロトコルの行に混入しうる | stdout の分離が macOS でのみ行われていた | Win32 の標準ハンドルと CRT の fd 1 を stderr へ向け、プロトコルは専用の複製ハンドルを使う（テストは Windows でも実行） |
| 7 | ネイティブエディタが Windows で開けない | macOS（AppKit）の実装だけがあった | Win32 の HWND 実装（DPI v2、resize と constraint、WM_CLOSE、ポンプ）。失敗時は汎用エディタへ fallback する |
| 8 | ベンダー UI でプリセットを変更すると、エディタが閉じ、二度と開けない | 子の close 境界待ちがメッセージを処理せずタイムアウトし、親は前回の close 失敗を理由に再オープンを拒否していた | 待機中にポンプし、前回の失敗を再オープンの阻害にしない |
| 9 | 制作の導線（Add Effect、Browser）で VST3 を選べない | 内蔵のプラグインだけを列挙し、検索はトラックとファイルだけが対象だった | カタログ由来の一覧、検索、楽器ピッカーを追加し、楽器は置換する |
| 10 | Browser の検索に `⌘F` と表示される | 表記が固定文字列だった | プラットフォーム別の表記にし、Windows では Ctrl+F と表示する |
| 11 | MIDI エフェクトの役割が UI で欠落する | Rust の `midi_effect` と TS の `midi` が一致していなかった | `midi_effect` に統一 |
| 12 | スキャン期限が守られない、stderr が捨てられる、完全な応答が捨てられる、子孫プロセスが残る、ブラックリストが一致しない | 監査で確認 | 期限内のハッシュ、stderr の分離、完全な応答の救済、Job Object、指紋付きのブラックリスト |
| 13 | 既定の探索パスが不足する（`%LOCALAPPDATA%\Programs\Common\VST3`）。拡張子の大文字を認識しない | 同上 | パスを追加し、再帰探索とループ防止を入れる |
| 14 | `floatctl launch` をパイプやキャプチャすると、永久に終わらない | 継承可能なハンドルを、detach 後のランタイムが保持していた | 自身の標準ハンドルの継承を外し、detach 時の stderr は一時ログへ書く |
| 15 | `floatctl events` が Windows で未実装のため、書き出しの完了と失敗を観測できない | Unix socket を前提にしていた | HTTP SSE の `/events` クライアントを実装 |
| 16 | `floatctl --help` の transport の例が誤っている | `"type"` と記載していた | `"action"` に修正 |
| 17 | SDK に依存するテストが Windows でリンクできない | `c++.lib` を固定で指定し、`ole32` が不足していた | Apple のみ libc++ を使い、ライブラリ経由でリンクする |
| 18 | 制作の保存で Massive X の state が保存されない（`state_ref: null`、`capture_incomplete`）。再読込で音色が消える | エディタ未接続時にベンダーから発生した `performEdit` を誰も消費せず、キャプチャのトークンが永久に無効になった。溢れと gesture 外の `performEdit` で `uncertain` が永久にラッチされた | 未接続時は不透明なベンダー状態として吸収し、次の静止境界で取得した blob を CommandBus で確定して上書きを破棄する（ADR-0095 追補） |
| 19 | ベンダー UI でプリセットを変えると、エディタが強制的に閉じ、一部が巻き戻る | 128 イベントのリングが溢れたのを「不確実」として、close と rollback していた | 外部の state 変化として扱い、窓は開いたままにする |
| 20 | コールドスキャンが 27 秒の予算を超え、4 件が未検査になる（863 MiB を全ハッシュ） | 内容のハッシュを指紋にしていた | stat の指紋（パス、種別、サイズ、mtime）にし、部分結果を保持して再開できるようにする。コールドは 9.9 秒、ウォームは 0.05 秒 |
| 21 | 再生中に sandbox の underrun が起きる | 子ワーカーが通常の優先度で動いていた | MMCSS の "Pro Audio" を使う（交互の A/B 4 組で、なしは 56〜581／インスタンス、ありは 4 組中 3 組が 0） |
| 22 | 150% DPI で Ozone 10 の UI が 100% で描画される | プラグインがホストのスケール通知を使わない | attach 後にも再通知する（Ozone は変化なし。既知の制約として記載） |

## 修正後の実測（抜粋）

- カタログ: 66件（内蔵11、VST3 55）。Kontakt と Massive X は instrument。
- headless の楽曲（4トラック: Massive X と Yamaha Compressor、Kontakt、Float Synth と REV-X Hall、Float Drums と Ozone EQ と Ozone Maximizer）: すべてのインスタンスが available。Ozone Maximizer の latency は 810 を報告。RT キャプチャ 12 秒、peak 0.636、dropped 0、xrun 0。オフラインレンダリング 16 秒、-15.5 LUFS。ミックス書き出しは 864,000 frames。
- SDK の note-expression-synth（基準音源）: RT とオフラインのどちらでも発音し、-21.8 LUFS。ノート配送はホストとして正しい。Massive X の既定プリセット「Agonic Drone」は、持続音が断続的なドローンである。無音区間はプリセットの特性で、エディタで確認した。
- underrun（16 秒の再生、インスタンスごと）: debug と NullBackend で 16〜31、release と NullBackend で 139〜272、release と WASAPI（96 kHz、960）で 19〜33、メッセージ待機の改善後は 2〜12。停止中は 0。
- SDK に依存するテスト: `FLOAT_REQUIRE_VST3_SDK=1` で、float-vst3、float-plugin-sandbox、float-plugin の SDK 実プラグインのテスト15本が Windows で初めて実行され、すべて合格。
- GUI: Massive X、Kontakt 8、Ozone 10 のネイティブ窓を表示した（150% DPI）。リサイズに追従し、× ボタンで閉じて再オープンできる。Ozone のホストを再生中に強制終了しても DAW は継続した。「Not responding」が表示され、Retry で復帰した。旧プロセスは残らなかった。
- 修正後、楽曲の再生中の underrun は、全インスタンスで 0（release、NullBackend、16 秒）。Massive X は、挿入直後、保存後、再読込後のいずれでも `plugin_state_capture_incomplete=false` で、`state_ref` が保存された。再読込後の blob のハッシュは一致した（既定状態）。GUI でベンダー UI からプリセットを変えても、エディタは開いたままで、保存時に state を取得した。
- 品質ゲート: `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、SDK バンドルを有効にした `cargo test --workspace -- --test-threads=1` は 955 passed、0 failed、8 ignored。`npm test` は 525 passed。`npm run build` は成功。

## 2026-10-03 の追補（未解決項目の解消）

| 項目 | 結果 |
|---|---|
| コンポーネントとコントローラの直接接続 | UI スレッドに固定したプロキシ経由に変更した。UI スレッドの `notify` は同期転送し、他のスレッドは SDK の参照ホストと同じく `kResultFalse` を返す（ADR-0033 追補）。実プラグイン4種の処理と state 復元を確認 |
| Ozone 10 の DPI | Ozone は `IPlugViewContentScaleSupport` を実装していなかった。従来は、存在しないメソッドの呼び出しを成功として扱っていた。非対応のビューのみ、Windows のビットマップ拡大を使う（[ADR-0097](../adr/0097-windows-vst3-editor-dpi.md)）。対応するビュー（Yamaha、Kontakt、Massive X）は PMv2 のまま |
| 楽器の二重挿入 | Service が sandbox の READY とスキャン情報から解決した役割で、Core が検証する。RPC と AI 経由でも Batch 全体を拒否する（ADR-0096）。既存の不正なプロジェクトは読み込み可能で、警告を出す |
| エディタ名がクラス ID になる | カタログの製品名を使う |
| `shutdown` で未保存の変更が破棄される | 挙動は維持する。応答に `unsaved_changes_discarded` などを追加した |
| 編集中のプリセット変更が保存されない | Massive X の Animator は、`beginEdit` の後に `endEdit` を送らずに値を送り続けるため、未完了のユーザージェスチャと誤認されていた。実入力由来の操作のみを保護し、ベンダー由来の値は外部の state として扱う（ADR-0095 追補）。Bassy Circuit は、保存後の再読込で復元され、RT でも発音した（peak 0.39〜0.48） |
| コールド状態のオフラインレンダリングが無音になる | 生成直後のオフライン用インスタンスが、ベンダーの非同期読込を待たずにレンダリングしていた。初回は最大5秒の実時間ペースの準備を行い、読込が確認できない場合は警告を付ける（ADR-0098）。Massive X の初回プレビューは -16.8 LUFS、Kontakt は -20.3 LUFS。SDK の音源はビット一致 |
| Massive X が鳴らない（環境） | NI のコンテンツとインデックスの状態に依存する。Massive X Factory Library は未インストール。デスクトップアプリ配下のプロセスでは、`%LOCALAPPDATA%` がパッケージ用の場所へリダイレクトされ、NI のデータベースが分かれる（[調査](2026-10-02-massive-x-kontakt-investigation.md)） |
| Kontakt の発音 | Factory Library 2 の Grand Piano で、RT、オフライン、保存後の復元のいずれでも発音 |

統合後のゲート: `cargo fmt --check`、workspace の Clippy（`-D warnings`）、SDK バンドルを有効にした `cargo test --workspace -- --test-threads=1` は 988 passed、0 failed、8 ignored。ゴールデンレンダリングは変わらない。`npm test` は 525 passed。`npm run build` は成功。

## 残る制約

- Massive X の安定した初期化は、NI 側の環境（Factory Library、インデックス、起動コンテキスト）に依存する。
- オフラインの準備時間（5秒）は、読込完了を保証しない。それより時間がかかる音源は無音になりうるため、警告で示す。
- Massive X のマクロをユーザーが実際にドラッグした場合の保護ジェスチャと Undo は、決定的なテストでのみ検証した。
- 150% の実画面、モニター間の DPI の変更、実機の ASIO、長時間の負荷、インストーラー版、人による試聴は未実施。
- GitHub Actions は未実行（未 push）。
