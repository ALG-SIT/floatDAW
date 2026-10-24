# 操作性10項目の実装と検証

Float DAWの再生操作、トラック編集、ミキサー表示を統合した。内蔵PreampはCleanとAnalogを選べ、入力ゲイン、Drive、出力ゲインを編集できる。検証は専用プロジェクトと独立した設定で行った。

## 変更と確認結果

| 項目 | 実装 | 主な確認 |
| --- | --- | --- |
| Spaceで再生・停止 | 再試行できる要求IDで、バックエンドが再生状態を一度だけ切り替える。文字入力、IME、修飾キー、長押しを保護する | ChromiumとWebKitの実キー入力で、最初の実バックエンド応答を保留したまま2回押し、`play → stop`を確認 |
| AU窓の配置 | 親と可視画面を基準に初期位置を決め、再表示時は位置を戻す。画面外は可視領域へ収める | AppKitの配置・再表示プローブ、座標とclampのテスト |
| パンの表示と入力 | 表示と整数入力を−100〜100にそろえ、バックエンドの−1〜1へ変換する | ミキサー・Inspector・各デバイスのテスト、両ブラウザーの操作、実バックエンド読戻し |
| マスター追加 | 既存マスターを選び、不在時だけ作成する | UIの呼出し数、実バックエンドの単一マスター制約 |
| クリップを含まない複製 | 設定とプラグイン状態を複製し、新しいトラックは空のクリップ一覧から始める | 元のMIDIと状態保持、Undo/Redo、保存・再起動 |
| トラック並べ替え | 専用ハンドルとpointer操作で並べ替える。閾値、キャンセル、スクロール、リスト外へのreleaseを扱う | Chromium・WebKitの実pointer、横・縦の領域外、zoomとスクロール |
| 複製ボタンの整理 | ミキサーの選択トラック用ボタンを整理し、ヘッダーなどの導線を保持する | UIテストと画面確認 |
| フェーダーの目盛り | 全ストローク、dB目盛り、M/S、トラック名を表示領域に収める | 1280×800・1920×1200の画像確認、操作位置と送信値 |
| AIのトラック音量 | 新しい編集値を−90〜+6 dBへ制限する。旧保存値とプラグイン・SENDのゲイン領域を保持する | CommandBus、AI、automation、previewの拒否・原子性、旧デモ読み込み |
| 内蔵Preamp | `builtin:float.preamp`を登録し、Clean/Analogと4パラメータをUIへ公開する | 実UIで挿入・4値編集・保存・再起動・再描画、DSPと無割り当てテスト |

## 入力経路の設計

再生切替は、画面に投影された古い状態からplay/stopを選ぶ方式から、バックエンドの原子的なtoggleへ移した。応答を受け取れなかった要求は同じIDで再送する。受付数は同時に生存する登録で制限し、閉じた窓の登録を回収する。

窓の世代を取得してからblocking処理へ進む間にも、窓を閉じられる。そこで、登録・実行・解放は窓のregistryを保持して世代を再確認し、その後に台帳を操作する。Destroyedも同じ順序で処理する。同じlabelで開いた新しい窓と、古い窓の遅延要求を分離した。

実際の`plugin-editor-<UUID>`は50 bytesである。sourceの上限を128 bytesに定め、実labelを使った回帰テストを加えた。HTTP automationは常に専用の名前空間へsourceを置き、nativeのmain窓やプラグイン窓の登録を保護する。ブラウザーのremote adapterは、インストール単位の固有sourceを3種類のtransport要求へ付ける。

プロジェクトの引き継ぎでは旧台帳をsealする。session guardの再取得に成功した場合に受付を再開する。実バックエンドの確認では、旧プロジェクトの最初の応答を保留して2回目のキー入力を待機させた後、専用runtime Aを終了してBを起動し、adapterをBへ接続した。Bは旧ticketを拒否し、再生停止とrevision 0を保持した。

## 検証結果

- Node 22、Rust 1.98.0を明示して、`npm ci`、frontend build、Vitest 1187件、Nodeテスト24件が成功した。
- workspaceのfmt、all-target Clippy、全テスト、training、engineのMiriが成功した。
- 同じworktreeでプラグインfixtureとhelperをビルドし、実CLAPの状態保持テストを実行した。
- 実WKWebViewでmainと2つのプラグイン窓を開き、同labelの再表示、旧ticketの拒否、他窓のticket保持を確認した。通常の開閉・登録・再生切替は100回中100回成功した。
- Preampは両ブラウザーの実UIから入力ゲイン+6 dB、Drive+18 dB、出力ゲイン−3 dB、Analogへ変更した。保存・再起動前後の96,000サンプルは最大差0、peak 0.7074337005615234で一致した。
- CleanのRT captureはdropped samples 0、非有限値0。DSPのbit-exact unity、Analogの非線形処理、モード復帰、旧状態互換を各層で確認した。
- 独立Lunaレビューはsecurity・logicの指摘0。検証前後の1255ファイルのSHA-256が一致した。

workspace初回のAI providerテストは、loopbackへの送信エラーで停止した。同じソースの再実行は成功した。UI受入では、selector、Nodeの出力バッファ、runtime再起動時のページ寿命、embedded driverのエラー表現を直した。各失敗ログと、修正後の検証を分けて保存した。

## 証拠と確認範囲

詳細は統合worktreeの`tmp/usability-integration/g8-final/final-summary.json`、`g8-native-actual/`と各generationのログに保存した。本文の数値はソフトウェア受入の結果である。実WKWebViewのIPC・窓寿命、ブラウザーの実キー入力、AppKitへ注入したイベントは別の確認層として扱う。

AUの実ハードウェアキー、複数の実ディスプレイ、実デバイスでの試聴は追加確認の範囲とする。プロジェクト境界の受入はruntimeの終了・起動とremote adapterの再接続で行い、nativeメニューのwarm-openは別の確認範囲とする。インストール済みアプリの置換と再起動は、別の承認で行う。
