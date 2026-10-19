# チャンネルストリップの配置とドラッグ操作

## 操作と配置

ミキサーと左インスペクターは、プラグイン、Sendと出力先、Pan、dB値、縦フェーダーと左右メーター、ミュート／ソロ、トラック名の順に表示する。フェーダーとメーターの上下端を揃え、音量と実際のレベルを同じ位置で読めるようにした。インスペクターでは、その下にトラック情報と折りたたみ式のプラグインパラメーター、音色の操作を置く。

ミキサーの通常トラックとマスターは幅140pxで揃える。プラグインの欄は168px、Sendまたはマスター詳細の欄は54pxを確保し、プラグイン数、長い名前、数値、詳細欄の開閉でPanとフェーダーの位置を動かさない。低いドックでは全体を縦にスクロールでき、高く広げるとフェーダーも伸びる。保存済みのドックの高さは引き継ぐ。

楽器とエフェクトの挿入欄を分け、それぞれの見出しに追加ボタンを置く。エフェクトの行を別のエフェクトの行へドラッグすると順番が変わり、移動先を枠線で表示する。Pointer Eventsを使い、WindowsでTauriのファイルドロップ処理がHTML5のドラッグを妨げる問題を避ける。ファイル取り込みの経路は維持する。並び替えの矢印ボタンは取り除いた。エフェクトを並べ替えても楽器の位置を保つ。キーボードではプラグインをフォーカスし、Alt＋上下矢印で動かせる。処理中、別トラックへの切替、チェーンの更新が起きた場合は古いドラッグを適用しない。

電源ボタンは幅12px・高さ14pxに固定し、有効状態ではアイコンの色だけを変える。背景色は透明にする。ミキサーとインスペクターのインサートは共通のCSSで行の高さ、枠線、余白と各操作ボタンを揃える。共通ボタンの最小高さ30pxを上書きし、上下の行へ重ならないようにした。

ミキサーとインスペクターのインサートに付けていたゲインリダクションの補助表示は取り除いた。通常のEQ、Compressor、Limiter、Gateを含め、インサートの行は20pxで揃える。


種類を確認できないプラグインは「未確認」の欄に分け、並べ替えの対象から外す。既知のエフェクトを動かしても未確認のインスタンスの位置は保つ。MIDIトラックに未確認のプラグインが残る間は楽器追加pickerを隠し、設定画面からの楽器追加は新しいMIDIトラックへ送る。カタログから消えた楽器をエフェクトと誤認して動かしたり、同じトラックへ楽器を重ねたりしない。

## 状態を保持するコマンド

並び替えには`ReorderPluginChain { track, instances }`を使う。既存の`ReplacePluginChain`はプラグインを作り直すため、並び替えには使わない。新しいコマンドは現在のインスタンスIDを過不足なく一度ずつ指定した場合だけ受け付け、既存の`EffectInstance`を移動する。同じ種類のプラグインを複数挿しても、パラメーター、バイパス、保存した状態、スロットID、レイテンシー、オートメーションとSendの参照を保つ。

UIは表示時のrevisionを付けて既存の`apply_batch`へ送る。CommandBusが検証、Batchの一括適用、履歴、Undo／Redoを担う。操作の権限はSafeとし、Command schemaの版を13へ上げた。TauriのIPCとプロジェクト保存schemaは変更しない。エンジンは既存の構造変更の経路でグラフを作り直す。

## 実バックエンドでの検証

`tmp/channel-layout-oct19/project`を専用の`float-desktop --headless --no-audio --automation-http-port 0`で開き、productionのReact画面をChromiumへ表示した。操作結果は`target/debug/floatctl --project tmp/channel-layout-oct19/project state`で取得した。

5トラックのうちPianoには8個のプラグインを挿し、2個のEQにそれぞれ＋6 dBと−6 dBを設定した。一方をバイパスし、そのEQへオートメーションを追加した。ミキサーでEQとCompressorの順番を入れ替え、Undo、Redo、インスペクターでのドラッグを順に行った。別の検査では、末尾のEQをドラッグしたまま一覧の上端へ寄せ、スクロール位置が87pxから0pxへ戻った後、先頭側へ移動できた。各操作後に全インスタンスの値をIDで照合し、設定、保存状態、バイパス、オートメーション、Send参照の保持を確認した。ブラウザーの例外は0件だった。

画面1440×1100pxで、通常トラックとマスターのフェーダーとメーターはすべてy=784〜996px、高さ212pxで揃った。Sendとマスター詳細の開閉、長いマスター数値の表示でも各操作部の位置は変わらなかった。左側を150pxへ狭めた場合、インスペクターの内幅とscrollWidthはともに118pxだった。プラグインは名前を省略表示し、電源と削除ボタンを同じ行に収める。

画像と測定記録は以下に置く。

- `tmp/channel-layout-oct19/layout-dark.png`
- `tmp/channel-layout-oct19/layout-final.png`
- `tmp/channel-layout-oct19/inspector-150.png`
- `tmp/channel-layout-oct19/geometry-final.json`
- `tmp/channel-layout-oct19/stress.json`
- `tmp/channel-layout-oct19/drag-acceptance.json`
- `tmp/channel-layout-oct19/scroll-drag-acceptance.json`

ネイティブWKWebView、WindowsのWebView2、実オーディオ／MIDI機器はこの検査の対象に含めない。

## レビューと品質ゲート

Claude Codeの`claude-opus-5-5`で実装をレビューし、Windowsでのドラッグ、カタログにない楽器の分類と追加先を修正した。最後に、ゲインリダクションの補助表示を外した状態を確認し、P1／P2の指摘はなかった。

- `cargo fmt --all -- --check`：成功。
- `cargo clippy --workspace --all-targets -- -D warnings`：成功。
- `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace -- --test-threads=1`：119スイート、1697件成功、20件ignored。ignoredの実機・live service・release測定は実行しない。
- `cd apps/desktop && npm test`：Vitest 88ファイル・864件、sidecar 21件成功。
- `cd apps/desktop && npm run build`：成功。既存のdynamic importとchunk sizeの警告がある。
- `cd apps/desktop && FLOAT_UI_TEST_PORT=1478 npx playwright test --workers 2 --output ../../tmp/channel-layout-oct19/playwright-release`：106件成功。
- 実バックエンドへ接続したChromium：ドラッグ、Undo／Redo、インスタンス状態の保持、一覧端での自動スクロール、位置の固定、幅150pxのインスペクターを確認した。

検証後は専用バックエンドとプレビューを終了し、通常の`npm run build`でフロントエンドを作り直した。検証用の接続先と認証tokenは配布用のビルドへ引き継がない。開始前からの`src-tauri/src/lib.rs`の変更はコミットへ含めない。GitHub Actionsは`main`へのpushとPRが対象で、この作業ブランチのpushでは起動しない。PRは作成しない。
