# Windows VST3 実制作検証と修正（2026-10-02）

Windows 11 Home 10.0.26300 / MSVC 14.44 / Rust 1.97.1 / WebView2 154 / 150% DPI 表示。
実機にインストール済みの VST3（Kontakt 8、Massive X、Yamaha 22種、iZotope Ozone 10・RX 10）
と、Steinberg VST3 SDK（MIT、`external/vst3sdk`）からビルドした AGain / ADelay /
note-expression-synth / host-checker を使い、headless（floatctl）とネイティブ GUI
（WebView2 を CDP で操作、プラグイン窓は Win32 で撮影・操作）の両方で楽曲を組み立てた。
Codex（GPT-5.6-Sol。指定の GPT-6.1-Sol は ChatGPT アカウントの Codex で
`model is not supported` となり利用不可）を並列ワーカーとして監査・実装に使った。

ブランチ: `fix/windows-vst3-hosting`。生成物・ログは ignored の `tmp/vst-win/`。

## 開始時点の状態

Windows では VST3 SDK ブリッジがビルドされず（`build.rs` が早期 return）、全 VST3 が
スタブへ degrade していた。つまり Windows で外部プラグインは一切使えなかった。

## 発見した問題と修正

| # | 問題（再現条件） | 原因 | 修正 |
|---|---|---|---|
| 1 | Windows で VST3 が一切ロードされない | ブリッジに Win32 ローダーが無い | `LoadLibraryExW`（バンドル `Contents/x86_64-win` と旧単体 DLL）、UTF-8→UTF-16、`InitDll`/`ExitDll`、`ole32` リンク、MSVC 向け `<cmath>` |
| 2 | Kontakt 8 のスキャン後にスキャナが exit 127 | `ExitDll` 未呼び出しのまま終了 | モジュール解放時に `ExitDll` を対で呼ぶ |
| 3 | Massive X が完全なスキャン結果を返した後 exit 21 → **永久ブラックリスト** | 終了時の `DLL_PROCESS_DETACH` で NI の ZeroMQ が assert | flush 後 `TerminateProcess` で終了（スキャナ・子ホスト） |
| 4 | Massive X がノートに反応しない | 子のメインスレッドで Win32 メッセージを処理していない | メインループと待機中に `PeekMessage` ポンプ、コマンド待ちを `MsgWaitForMultipleObjectsEx` 化 |
| 5 | 子ホストが DAW 異常終了後も残る | Windows に親死亡検知が無い | 全子プロセスを kill-on-close Job Object に登録（回帰テストあり） |
| 6 | プラグインの stdout がプロトコル行に混入しうる | stdout 分離が macOS のみ | Win32 標準ハンドルと CRT fd 1 を stderr へ、プロトコルは専用複製ハンドル（テストを Windows でも実行） |
| 7 | ネイティブエディタが Windows で開けない | macOS(AppKit) 実装のみ | Win32 HWND 実装（DPI v2、resize/constraint、WM_CLOSE、ポンプ）。失敗時は汎用エディタへ fallback（Codex） |
| 8 | ベンダー UI でプリセット変更後、エディタが閉じ二度と開けない | 子の close 境界待ちがメッセージを処理せずタイムアウト、親は前回の close 失敗で再オープンを拒否 | 待機中のポンプ、前回失敗を再オープン阻害にしない |
| 9 | 制作導線（Add Effect / Browser）で VST3 を選べない | 内蔵のみ列挙、検索はトラック/ファイルのみ | カタログ由来の一覧・検索・楽器ピッカー、楽器は置換（Codex） |
| 10 | Browser 検索に `⌘F` 表示 | 固定文字列 | プラットフォーム別表記と Ctrl+F |
| 11 | MIDI エフェクトの役割が UI で欠落 | Rust `midi_effect` と TS `midi` の不一致 | `midi_effect` に統一（Codex） |
| 12 | スキャン期限が守られない・stderr 破棄・完全応答の破棄・子孫プロセス残留・ブラックリスト不一致 | 監査で確認 | 期限内ハッシュ、stderr 分離、完全応答の救済、Job Object、指紋付きブラックリスト（Codex） |
| 13 | 既定探索パス不足（`%LOCALAPPDATA%\Programs\Common\VST3`）・拡張子大文字 | 同上 | 追加、再帰探索とループ防止（Codex） |
| 14 | `floatctl launch` をパイプ/キャプチャすると永久に終わらない | 継承可能ハンドルを detach 後のランタイムが保持 | 自身の標準ハンドルの継承を外し、detach 時の stderr を一時ログへ |
| 15 | `floatctl events` が Windows 未実装（書き出し完了/失敗を観測不能） | Unix socket 前提 | HTTP SSE `/events` クライアントを実装 |
| 16 | `floatctl --help` の transport 例が誤り | `"type"` と記載 | `"action"` に修正 |
| 17 | SDK 依存テストが Windows でリンク不能 | `c++.lib` 固定、`ole32` 不足 | Apple のみ libc++、ライブラリ経由でリンク |
| 18 | 制作の保存で Massive X の state が保存されない（`state_ref: null`、`capture_incomplete`）→ 再読込で音色消失 | エディタ未接続時のベンダー発 `performEdit` を誰も消費せずキャプチャトークンが永久に無効。溢れ・gesture外 `performEdit` で `uncertain` が永久ラッチ | 未接続時は不透明なベンダー状態として吸収、次の静止境界で取得した blob を CommandBus で確定し上書きを破棄（ADR-0095 追補、Codex） |
| 19 | ベンダー UI でプリセットを変えるとエディタが強制クローズ・部分的に巻き戻し | 128 イベントリング溢れを「不確実」として close/rollback | 外部 state 変化として扱い、窓は開いたまま（Codex） |
| 20 | コールドスキャンが 27 秒予算を超え 4 件未検査（863 MiB を全ハッシュ） | 内容ハッシュ指紋 | stat 指紋（パス・種別・サイズ・mtime）、部分結果の保持と再開。コールド 9.9 秒、ウォーム 0.05 秒（Codex） |
| 21 | 再生中の sandbox underrun | 子ワーカーが通常優先度 | MMCSS "Pro Audio"（交互 A/B 4組で、なし 56〜581/インスタンス、あり 4組中3組 0） |
| 22 | 150% DPI で Ozone 10 の UI が 100% 描画 | プラグインがホストのスケール通知を使わない | attach 後にも再通知（Ozone は変化なし。既知の制約に記載） |

## 修正後の実測（抜粋）

- カタログ: 66件（内蔵11、VST3 55）。Kontakt/Massive X は instrument。
- headless 楽曲（4トラック：Massive X+Yamaha Compressor、Kontakt、Float Synth+REV-X Hall、
  Float Drums+Ozone EQ+Ozone Maximizer）: 全インスタンス available、Ozone Maximizer の
  latency 810 を報告。RT キャプチャ 12 秒 peak 0.636 / dropped 0 / xrun 0、
  オフラインレンダ 16 秒 -15.5 LUFS、ミックス書き出し 864,000 frames。
- SDK note-expression-synth（基準音源）: RT・オフラインとも発音（-21.8 LUFS）。
  ノート配送はホストとして正しい。Massive X の既定プリセット「Agonic Drone」は持続音が
  断続的なドローンで、無音区間はプリセット特性（エディタで確認）。
- underrun（16 秒再生、インスタンスごと）: debug+NullBackend 16〜31 → release+NullBackend
  139〜272 → release+WASAPI(96 kHz/960) 19〜33 → メッセージ待機改善後 2〜12。停止中は 0。
- SDK 依存テスト: `FLOAT_REQUIRE_VST3_SDK=1` で float-vst3 / float-plugin-sandbox /
  float-plugin の 15 本の SDK 実プラグインテストが Windows で初めて実行され全て合格。
- GUI: Massive X・Kontakt 8・Ozone 10 のネイティブ窓を表示（150% DPI）、リサイズに追従、
  ×ボタンで閉じて再オープン可。Ozone ホストを再生中に強制終了しても DAW は継続し、
  「Not responding」表示から Retry で復帰（旧プロセス残留なし）。

- 修正後: 楽曲の再生中 underrun は全インスタンス 0（release、NullBackend、16 秒）。
  Massive X は挿入直後・保存後・再読込後とも `plugin_state_capture_incomplete=false`、
  `state_ref` が保存され、再読込後の blob ハッシュが一致（既定状態）。GUI で
  ベンダー UI からプリセットを変えてもエディタは開いたまま、保存で state を取得した。
- 品質ゲート: `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
  SDK バンドルを有効にした `cargo test --workspace -- --test-threads=1` が 955 passed / 0 failed /
  8 ignored。`npm test` 525 passed、`npm run build` 成功。

## 2026-10-03 追補（GPT-6.1-Sol による未解決項目の解消）

| 項目 | 結果 |
|---|---|
| コンポーネント／コントローラの直接接続 | UI スレッドに固定したプロキシ経由に変更。UI スレッドの `notify` は同期転送、他スレッドは SDK 参照ホストと同じく `kResultFalse`（ADR-0033 追補）。実プラグイン4種の処理・state 復元を確認 |
| Ozone 10 の DPI | Ozone は `IPlugViewContentScaleSupport` を実装していなかった（従来は存在しないメソッドへの呼び出しを成功扱い）。非対応ビューのみ Windows のビットマップ拡大へ（[ADR-0097](../adr/0097-windows-vst3-editor-dpi.md)）。対応ビュー（Yamaha/Kontakt/Massive X）は PMv2 のまま |
| 楽器の二重挿入 | Service が sandbox READY とスキャン情報から解決した役割で Core が検証。RPC/AI 経由でも Batch 全体を拒否（ADR-0096）。既存の不正プロジェクトは読込可能で警告 |
| エディタ名がクラス ID | カタログの製品名を使用 |
| `shutdown` の未保存破棄 | 挙動は維持し、応答に `unsaved_changes_discarded` 等を追加 |
| 編集中のプリセット変更が保存されない | Massive X の Animator が `beginEdit` 後に `endEdit` なしで値を送り続け、未完了のユーザージェスチャと誤認していた。実入力由来の操作のみを保護し、ベンダー由来の値は外部 state として扱う（ADR-0095 追補）。Bassy Circuit を保存→再読込で復元・RT 発音（peak 0.39〜0.48） |
| コールド状態のオフラインレンダ無音 | 生成直後のオフライン用インスタンスがベンダーの非同期読込を待たずにレンダしていた。初回は最大5秒の実時間ペース準備を行い、読込未確認の警告を付与（ADR-0098）。Massive X 初回プレビュー -16.8 LUFS、Kontakt -20.3 LUFS。SDK 音源はビット一致 |
| Massive X が鳴らない（環境） | NI のコンテンツ／インデックス状態に依存。Massive X Factory Library は未インストール。Claude デスクトップアプリ配下のプロセスでは `%LOCALAPPDATA%` がパッケージ用の場所へリダイレクトされ、NI データベースが分かれる（[調査](2026-10-02-massive-x-kontakt-investigation.md)） |
| Kontakt の発音 | Factory Library 2 の Grand Piano で RT・オフライン・保存復元とも発音 |

統合後のゲート: `cargo fmt --check`、workspace Clippy（`-D warnings`）、SDK バンドル有効の
`cargo test --workspace -- --test-threads=1` 988 passed / 0 failed / 8 ignored、
ゴールデンレンダ不変、`npm test` 525 passed、`npm run build` 成功。

## 残る制約

- Massive X の安定した初期化は NI 側の環境（Factory Library、インデックス、起動コンテキスト）に依存する。
- オフラインの準備時間（5 秒）は読込完了の保証ではない。それ以上かかる音源は無音になり得るため、警告で示す。
- Massive X のマクロをユーザーが実際にドラッグした場合の保護ジェスチャ／Undo は、決定的テストでのみ検証済み。
- 150% の実画面、モニター間の DPI 変更、実機 ASIO、長時間負荷、インストーラ版、人間による試聴は未実施。
- GitHub Actions は未実行（未 push）。
