# ワークスペース UX の改善（2026-10-03）

## 問題と挙動

アレンジメントと下部のエディタが縦方向のスペースを奪い合っていた。デバイスのピッカーを開くとラックの配置が変わった。リージョン上での通常の縦のホイール入力がキャンセルされていた。トランスポートは停止中にメーターのポーリングを止めるため、最後の値が表示されたままになっていた。

- 下部のエディタは280pxで開き、タブを切り替えても、ユーザーがリサイズした高さを保持する。
- ヘッダーには、明示的な表示と非表示のコントロールがある。Cmd/Ctrl+J は、エディタの入力欄からも動作する。
- 折りたたむと、アンカーされたピッカーは閉じ、非表示になったフォーカスはトグルへ移る。
- デバイスの追加コントロールは、チェーンに沿って配置される。検索可能なプラグインのピッカーは、ラックの外に描画し、カードの寸法を保つ。
- Escape でトリガーのフォーカスに戻る。ピッカーの外側のポインター、フォーカスの移動、アンカーのスクロール、ウィンドウのリサイズで、非モーダルのピッカーを閉じる。ピッカー自身の結果をスクロールしても閉じない。
- シンセは9つのノブをまとめて表示する。通常のエフェクトは、コンパクトな3列のグリッドとヘッダーを使う。大きなベンダーのパラメータのセットは、検索、ページング、内部のスクロール領域を保持する。
- ミキサーのパン、ゲイン、ミュート／ソロ、インサートは、通常のドックに収まる。センドは開閉式とした。インサートの数が増えてもフェーダーの配置がずれない。
- 通常のリージョン上のホイール入力は、共有の縦方向のアレンジメントのビューポートに届く。Horizontal や Shift のホイールは横方向にパンし、Ctrl や Meta のホイールはズームする。範囲スライダーのスクロールバーは、ネイティブの比例の横スクロール面に置き換えた。矢印、Page、Home／End の操作は、そのコントロールの中にとどまる。
- スクロールのつまみは、操作中に表示され、操作が終わって800ms後に透明になる。
- メーターは、停止中もプレビューやプラグインの余韻を含め、実際の出力を読み続ける。ピークホールドの減衰は、入力される値の変化とは独立して進む。これにより、実際の停止中の出力を隠さずに無音を消せる。
- ピアノロールは、描画モードでペンのカーソルを使う。D と V でツールを選択できる。ドラッグで描く間は長さをプレビューする。クリックは直前のノートの長さを再利用する。ダブルクリックでポイントしたノートを削除する。選択モードの空の領域でダブルクリックすると、ノートを追加する。
- MIDI の編集は、既存のバッチコマンドと Undo を通してコミットされる。
- ベロシティと CC／ピッチベンドのレーンは、最初は折りたたんでおく。ツールバーから独立して開く。両方を閉じると、ドックの高さを増やさずに、ノートグリッドに約96px が戻る。レーンを表示すると、横方向の整列が復元される。コントローラーを非表示にすると、非表示のイベントの選択を消し、未完了のコントローラーのジェスチャをキャンセルする。
- 上部のツールバーは、繰り返しのテキストではなく、名前付きのアイコンボタンとツールチップを使う。
- タイムラインの右クリックメニューは、ポータルで描画し、ウィンドウの内に収める。Escape と外側のクリックで閉じる。既存のローカライズされたアクセシブル名は残す。

## レイアウトの受け入れ

Chromium、macOS、1280×800、既定の compose レイアウト、MIDI クリップを選択した状態。

| 対象 | 変更前 | 変更後 |
| --- | ---: | ---: |
| 下部の MIDI ドック | 459px | 280px |
| アレンジメントのセクション | 96px | 290px |
| 上部のツールバー | 68px | 53px |

1280×720 では、MIDI のノートのワークスペースは100px 以上を保つ。960×720 では、上部のツールバーは65px 未満に収まる。

回帰テストスイートは次も確認する。ピッカーを開いてもカードの範囲が変わらないこと。通常のカードのはみ出しがゼロであること。ドックを折りたたんだ後、閉じたピッカーのフォーカスが正しいこと。12トラックの縦のホイールのスクロール。一時的なつまみ。ビューポートに収まるメニュー。

## 検証

フロントエンドのゲートは、このチェックアウトの npm の依存関係と、明示的に分離した Vite のテストポートを使う。他の作業ツリーのプロセスやビルドの出力は、証拠として使っていない。

```sh
cd apps/desktop
npm ci
npm test
npm run build
FLOAT_UI_TEST_PORT=1438 npx playwright test --reporter=line
```

結果は次のとおり。Vitest の 53 files、532 tests と sidecar のスクリプトテスト9件が合格。本番ビルドは合格。Chromium の UI テスト55件が合格。新しい操作の確認は `playwright/workspace-ux.spec.ts`、PianoRoll のテスト、Timeline の操作のテスト、ピッカーのテスト、独立したメーターの減衰のテストに含まれる。

`cargo fmt --all -- --check` と、警告をエラー扱いにした workspace の Clippy は合格。`cargo test --workspace` は、992 passed、13 ignored。ignore したデバイス、ライブサービス、パフォーマンスのゲートは、検証済みとして数えていない。

最初の Linux の `agent-acceptance` の実行では、その時点のブラウザのテスト54件はすべて合格した。しかし、実バックエンドのレイアウトのゲートが、閉じたミキサーのセンドのジオメトリを検出した。閉じた開閉式の中身は、レイアウトから明示的に外すようにした。ゲートそのものは緩めていない。`scripts/ui_layout_check.sh --work "$PWD/tmp/ux-review/layout-gate" --keep` は、表示領域からのはみ出しゼロで合格した。EQ、Reverb、Drums のすべてのスライダーに到達できる。

実バックエンドの検証は、このチェックアウトから新しくビルドしたものを使った。

```sh
cargo build -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins
FLOAT_CONFIG_DIR="$PWD/tmp/ux-review/config" target/debug/float-desktop \
  --headless --project "$PWD/tmp/ux-review/project" --no-audio --automation-http-port 0
target/debug/floatctl --project tmp/ux-review/project script tmp/ux-review/seed.jsonl
cd apps/desktop
npm run floatui -- --project ../../tmp/ux-review/project --port 1437 open
npm run floatui -- --project ../../tmp/ux-review/project --port 1437 snapshot
```

テストプロジェクトは、12トラック、16小節の MIDI クリップ1つ（ノート16個）、Float Synth と Chorus を含む。バックエンドのリビジョンと描画された UI のリビジョンは、どちらも4に達した。通常のラックのカードは、どちらも、クライアントとスクロールの高さが一致した。UI の描画入力は、CommandBus を通してノートを1つ追加した（リビジョン5、ノート17個）。キーボードの Undo で、ノートは16個に戻った（リビジョン6）。

```sh
target/debug/floatctl --project tmp/ux-review/project transport_control '{"action":{"action":"play"}}'
target/debug/floatctl --project tmp/ux-review/project capture tmp/ux-review/real-output.wav --seconds 2
target/debug/floatctl --project tmp/ux-review/project query_track_meters '{}'
target/debug/floatctl --project tmp/ux-review/project transport_control '{"action":{"action":"stop"}}'
target/debug/float-audio-lab analyze --wav tmp/ux-review/real-output.wav \
  --report-json tmp/ux-review/real-analysis.json
```

キャプチャは、48 kHz ステレオ、96,256 frames、dropped samples 0、peak 0.244044、RMS 0.067149、non-finite samples 0。ライブのピアノのメーターは、L 0.201578、R 0.215860 を読んだ。停止後、24個のトラックのメーターのバーと12個のホールドマーカーは、すべて 0% に戻った。このヌルバックエンドのデバッグ実行では、スケジューリングによる xrun の通知があった。これは機能の証拠であり、オーディオデバイスやリアルタイムのパフォーマンスの受け入れの結果ではない。

ローカルのスクリーンショットとマシンのログは、生成された成果物であり、コミットしていない。

- `tmp/ux-review/real-midi.png` と `real-devices.png`: 実バックエンドを使った React の画面
- `tmp/ux-review/after-midi.png`、`after-devices.png`、`after-mixer.png`、`after-scroll.png`: 再現可能なブラウザのレイアウトの例
- `tmp/ux-review/after-midi-collapsed.png`: 表現レーンが既定で閉じている状態
- `tmp/ux-review/unit-lanes2.log`、`build-lanes2.log`、`browser-lanes2.log`、`fmt-final.log`、`clippy-final.log`、`rust-final.log`: ゲートの出力

## 境界

Command、スキーマ、永続化、DSP、RT のコールバック、ネイティブのメニューのコードは変更していない。ネイティブの macOS と Windows のメニューへの移行は別作業である。今回の変更は、アイコンのコントロールでテキストを減らすもの。

次の項目は検証していない。ネイティブの WKWebView と Windows での描画の受け入れ、ベンダーのエディタのウィンドウ、実際のオーディオと MIDI のデバイス。任意に大きなプラグインのパラメータの集合や、専用のサンプラーとドラムのエディタは、内部のスクロールや、ユーザーがリサイズした大きいドックを必要とする場合がある。コントロールには到達できる。

## 追補: ライブラリ、インスペクター、リサイズ、トランスポート

### 指摘事項と採用した構造

- ミキサーは `height: max-content` とスタート揃えを使っており、小数のグリッド行と組み合わさっていた。交差軸のサイズを明示することで、フェーダーとメーターがリサイズされたドックを使うようにした。ストリップの最小サイズにより、非常に短いドックでもスクロールを保つ。
- ブラウザのタブは反応せず、古い CSS によって隠されてもいた。現在は、Add、Project、Loops を選択できる。キーボードでも操作できる。インストゥルメントのピッカーはポータルで描画し、サイドバーを押しのけない。レンダリングのテストで、コンポーネントの CSS の import が、グローバルのスタイルより前に評価されていることを検出した。現在は、エントリポイントが上書きの順序を管理する。検索欄の枠線とフォーカスの表示は、1種類に統一した。
- ソースのライブラリと、選択のインスペクターは、別々の役割を保つ。どちらかを削ると、有用なソースや選択の操作が隠れる。両方を1つにまとめると、同じペインを奪い合う。
- 無効だった Favorites と Recent のショートカット、重複したインポートのフッター、インスペクターの Basic と Detail の説明タブを削除した。実際のプレビューのファイルは、Project に残す。ループのフォルダの選択は、フォルダが存在すれば引き続き使える。
- インスペクターのトラックのゲインとパン、クリップのゲインは、既存のバッチコマンドを使い、直接編集できる。拒否された場合は、正の値に戻す。古い失敗が、別の選択を更新することはない。Undo とエフェクトの状態の変更では、音色のコントロールを更新する。音色のコントロールは、任意の開閉式になった。デバイスとクリップの完全な編集は、引き続きドックで行う。
- ループは、録音のオプションの内側に隠れていた。現在は、ループと先頭に戻るが、直接のトランスポートのボタンになった。L と 0 のショートカットがあり、バックエンドの応答を確認する。範囲のないループは、その設定方法を示す。UI で範囲を勝手に作ることはしない。録音中、またはプラグインの状態をキャプチャ中は、シークは使えない。

追加で確認された欠陥も修正した。

- コマンドパレットには、キーボードで候補を選ぶ手段がなかった。
- 書き出しには、フォーカスを閉じ込める仕組みと、復元する仕組みがなかった。
- トラックのメニューは閉じられず、トラック名の変更中に Escape を押すと、入力した名前がコミットされていた。

テンポは、blur でコミットする。20〜400 BPM を検証し、拒否された編集は元に戻す。新しいテキストはすべて、対応する16ロケールの辞書に翻訳している。


### 検証

- `npm ci` と `npm run build` は合格。既存の Vite の dynamic import と chunk サイズの警告は残る。依存関係の audit の警告は、lockfile を変更して対処していない。
- `npm test` は、55 Vitest files、560 tests と sidecar テスト9件が合格。
- `FLOAT_UI_TEST_PORT=1442 npx playwright test --reporter=line` は、Chromium のテスト62件が合格。追補のテストは、ドックの拡張、ループとシークの契約、動作するブラウザのカテゴリ、メニューの安定したジオメトリ、検索のフレームが1つであること、620×440 のダイアログ、録音オプションの閉じる操作、テンポのコミット、パレットのキーボード実行、名前変更のキャンセルを扱う。標準のワークスペースのチェックは、960×720 と 1280×720 を含む。
- `cargo fmt --all -- --check` と `cargo clippy --workspace --all-targets -- -D warnings` は合格。`PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace` は、992 passed、13 ignored。ignore された理由は、デバイスとパフォーマンスの前提条件が有効化されていないため。
- `scripts/ui_layout_check.sh --work "<作業ディレクトリ>/tmp/ux-followup/real-layout-absolute" --keep` は、実際のヘッドレスのバックエンドと React の UI を使い、違反0で合格。
- `scripts/agent_accept.sh --work "<作業ディレクトリ>/tmp/ux-followup/agent-accept" --keep` は合格。ピーク 0.5、キャプチャ 49,152 frames、不連続0。これはヌルの音声による機能の検証であり、物理デバイスのリアルタイムのパフォーマンスの受け入れではない。
- 実バックエンドの追補検証: `floatctl launch --project P --new-project --no-audio --http-port 0`、`add-track`、`apply_batch(set_loop_region)`、`seek 48000` の後、`floatui --project P --port 1445 open` を実行し、Loop と Return to start を UI でクリック。インスペクターのゲインをキーボードで1段階変更した。`floatctl state` で、リビジョン 4、loop_enabled=true、position_sample=0、gain_db=-0.5 を確認。UI とバックエンドは一致した。再現スクリプトは `tmp/ux-followup/live-verification.py`、測定結果は `tmp/ux-followup/live-result.json`。生成されたファイルはコミットしていない。
- スクリーンショット: `tmp/ux-followup/mixer-compact.png`、`mixer-expanded.png`、`browser.png`、`template-short.png`、`real-inspector.png`、`real-browser.png`。ブラウザのテストのトレースと JSON のリサイズの測定は、`apps/desktop/test-results/` 配下に生成される。
- Rust、バックエンドの IPC、プロジェクトのスキーマ、エンジンのグラフ、RT のコードは変更していない。ネイティブの WKWebView と Windows の描画、実際のオーディオと MIDI のデバイス、ベンダーのエディタのウィンドウは、未検証のまま。ブラウザと合成入力の成功は、これらを証明しない。

この最終版の push 後の GitHub Actions は、ローカルの結果とは別に確認する必要がある。PR #21 の以前の実行は、この追補を検証していない。
