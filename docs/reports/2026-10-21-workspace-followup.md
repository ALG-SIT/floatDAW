# 制作画面の余白・開閉・分析の改善

## 表示と操作

ループの進捗欄は検索・索引作成中だけ表示する。再ロードボタン、下部のクリップタブと専用編集欄、インスペクターの音のキャラクター、分析のリアルタイムピーク監視は削除する。ループ結果は上から詰め、進捗欄の下だけをスクロールする。分析欄は上揃えにし、親グリッドによる行の引き伸ばしを防ぐ。

左右と下部の開閉は右上の3つのトグルへ集約する。表示状態を押下状態として示し、パネル内の重複する閉じるボタンを取り除く。右パネルのフォーカスは選択中タブへ移し、閉じた際に呼び出し元へ戻す。

ネイティブスクロールバーの幅をゼロにし、共通の固定レイヤーへ半透明のthumbを重ねる。スクロール後850msでフェードする。縦横スクロール、thumbドラッグ、trackクリック、キーボードを扱う。タイムラインの横スクローラーは高さを確保せず、表示領域の下辺へthumbを配置する。

Canvasの寸法はDPRを掛けた後に整数へ丸める。リサイズと描画は同じフレームで実行し、描画前にbitmapだけを消去しない。ドラッグ中のテキスト選択を防ぎ、入力欄の通常の選択操作は残す。

BPMは再生位置に対応するテンポ区間の値を表示する。入力中はフォーカス開始時の区間を保持し、再生位置の移動で編集対象を切り替えない。値を変えずにフォーカスを外してもCommandを発行しない。

## 分析

分析上限とメモリ削減は[Project Analysisの処理範囲とメモリ](2026-10-21-project-analysis-budget.md)に記す。上限は43,200,000 frameで、48 kHzで15分、96 kHzで7.5分となる。previewの12,000,000 frame上限は維持する。

## 画面の検証

隔離された `tmp/workspace-polish/live-project` と `live-config` を使い、headless runtimeへIABから実際のReact UIを接続した。CommandBus経由でMIDIトラック1本、4小節のクリップ1個、ノート16個、120→96 BPMのテンポ変化を作成した。

- `floatctl --project tmp/workspace-polish/live-project add-track 'Studio Piano' midi`
- `floatctl … create_midi_clip` と `apply_batch` でクリップ・ノート・テンポ変化を作成
- 再生位置を移してBPMが120→96→120へ切り替わることを確認
- 右パネル幅を356→268→338 pxへ変更し、タイムラインとルーラーの表示を確認
- 分析ボタンは高さ38 px、範囲ボタンは30 px、両者の間は2 px
- タイムラインはoffsetWidth918 / clientWidth916 / border左右各1 px、分析は312 / 312 pxでスクロールバーの予約幅は0
- スクロール中のthumbの位置とサイズ、待機後の非表示をDOMで確認
- IABのerror/warnログは0件

画像は `tmp/workspace-followup/verified.png`、`analysis-fixed.png`、`loops-fixed.png`、`expression-current.png`、`tempo-current.png` に保存した。後者2枚はデザイン提案の参照画像でもある。

## デザイン提案

ベロシティ・ピッチベンド・テンポマップと、起動・読み込み画面はProduct Designで3つの画像を生成した。現行の配色・浮島・アプリアイコンを参照し、レーン構成と編集方法を比較する。これらの再設計の実装は選択された画像を基準にする。具体的な削除・余白・表示不具合の修正は上記の実装に含む。

## ログ

既存のuiHealth記録では保留中Command0、resync idle/ok、applied/committed/painted revision1を確認した。分析のログにはFull解析が115.2秒の音声に147.452秒を要した例があり、補助配列を減らす判断の材料とした。実機プラグインを含むレンダー時間とDSP単体の計測値は分けて扱う。

## 品質ゲート

- `npm run build`: 成功。chunk sizeとdynamic importの既知の警告あり。
- `npm test`: Vitest 92 files / 898 tests、Node 22 testsが成功。
- `cargo fmt --all -- --check`: 成功。
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `cargo test --workspace`: 成功。
- `git diff --check`: 成功。

ブラウザでの確認はCodex内のIABと実バックエンドを使用した。今回の追加修正に対するPlaywright CLI、ネイティブWKWebView E2E、GitHub Actionsは実行していない。
