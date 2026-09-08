# UI操作による作曲・再生性能の検証 — 2026-09-07

対象: `6d5afb661114efb3bbe7f191a29c5a6069ee4a6a`。製品コードの変更なし。
前回のRPC中心の制作から進め、ブラウザのマウス・キーボードで曲を制作した。

## 制作と検証経路

「Glass Steps」: 120 BPM、4/4、8小節。内蔵Float SynthのPluck音色による
アルペジオとBass音色によるベース。アルペジオにReverbを挿入した。

以下はすべて実UIの操作で行った。プロジェクト状態をAPIで直接作成する方法は使っていない。

- 新規開始画面で「Make a beat」をクリックして音源・4小節クリップを作成。
- ピアノロールで16音をマウス入力。別のInstrumentトラックへ8音のベースを描き、各ノート末尾をドラッグして0.5→1.5拍へ伸長。
- インラインでトラック名変更、Bass / Pluckプリセット選択、Reverb追加。
- タイムラインの右クリックメニューから各クリップを複製し、8小節に拡張。
- ルーラーをドラッグしてループ範囲を設定。保存、再生中のノート選択・半音移調・Undoを実施。

起動・終了、状態照合、RT出力キャプチャ、性能カウンター取得だけに `floatctl` を使用した。
UI操作はPlaywrightの実pointer/keyboard入力であり、DOMイベントの合成やプロジェクトを書き換えるpage.evaluateは使っていない。
DOM/自動操作snapshotは位置・表示・revision・性能の観測にのみ使用した。

主な成果物: `artifacts/ui-composition-20260907/`（git管理対象外）。
プロジェクト: `GlassSteps.floatproj`。

## 確認した不具合

### P1: 選択したクリップとDevice Chainの編集対象が一致しない

再現手順:

1. Glass arpeggioのトラックを選択し、Device Chainを開く。
2. Round bassの**タイムラインクリップ**をクリックする。
3. InspectorはRound bassへ切り替わるが、Device ChainにはGlass arpeggioのSynthとReverbが残る。
4. `+ Add Effect → Chorus` を選ぶ。
5. `query_state` ではGlass arpeggioにChorusが追加され、Round bassには追加されない。

入力対象を取り違えた状態で音作りしてしまう。今回の追加はUndoで戻した。
`wrong-device-target.json`、`05-loop-error-device-mismatch.png`、`06-wrong-chorus-target.png` に証拠を保存。production UI＋releaseでも再現し、`production-wrong-target.json` と `09-production-wrong-target.png` に追加記録した。

コード上、`App.tsx:3150` のクリップ選択はクリップIDのみ更新し、トラック選択を更新しない。
Device Chainの挿入先は `App.tsx:3356` の `selectedTrack.track_id`。
この別々の選択状態が原因と考えられる。クリップ選択時に対象トラックを揃えるか、
Device Chainに現在の編集対象を明示して切り替える導線が必要。

### P1: ループ範囲のドラッグ終端がマウスを離すタイミングで変わる

ルーラーの同じ開始位置から同じ終端まで20ステップでドラッグ。
終点ですぐ離す場合と、120 ms待って離す場合を交互に各3回、production UI＋releaseバックエンドで比較した。

`production-loop-trials.json` が最終の再現記録。意図した終端とseek位置は768,000 samples。
待ちなしでは691,328／652,992／614,656 samplesに確定した（3/3）。120 ms待つと3/3で768,000 samplesに一致した。最大で153,344 samples＝約3.195秒、意図した終端より短い。
制作時のdebug UIでも同じ不具合を確認した（`ui-created-debug.json`）。

`Timeline.tsx:625` はpointer moveの終端をReact stateに設定し、
`Timeline.tsx:685` のpointer upはそのstateを読み取ってcommitしている。
pointer up自身の座標を確定値にしていないことと、観測した取りこぼしが整合する。
単にループ表示が遅れる問題ではなく、保存される実際のループ範囲が変わる。

### P2: 範囲未設定でループボタンを押すと、説明のない内部エラーが表示される

曲・クリップがある新規プロジェクトで、範囲を作る前に「Toggle Loop」をクリックすると、
`enabled project loop must have loop_start < loop_end` が表示され、ループは有効にならない。
既存の選択クリップ／全曲から初期範囲を作るか、範囲をドラッグする案内が必要。
`App.tsx:1694` は0〜0の範囲をそのまま有効化している。
画像 `05-loop-error-device-mismatch.png` に記録した。

### P2: ホイール操作でpassive listenerのエラーが繰り返し出る

タイムライン上の実マウスホイール操作で
`Unable to preventDefault inside passive event listener invocation.` を記録した。
`Timeline.tsx:533` がReactのonWheelで常に `preventDefault()` している。
この時点で音声停止やデータ損失は観測していない。ログ汚染と、既定動作の抑止が機能しない問題として扱う。

### P2: 1280×720でピアノロール下部が画面外にはみ出す

production UIで1280×720に変更すると、ピアノロール／CC・PBレーンの下端がy=733となり、ウィンドウ高720を13 px超えた。ステータスバーの上端y=693より40 px下まで伸びている。初回の作曲画面でも同じはみ出しを観測。
`11-small-window.png` と `followup-ui-results.json` のsmallWindowに矩形を保存した。小さい画面ではエディターの高さ配分・最小高を調整する必要がある。

## 測定条件と制約

- Apple M4 Max、64 GiB RAM、macOS 27.0、arm64。
- `cargo build --release -p float-desktop --bins` 成功。
- UIはViteのproduction build。既存distを使わず、専用の出力先へビルド。
- 48 kHz、256 frames。1ブロック予算5.333333 ms。NullBackendの実時間再生＋RTマスター出力タップ。
- Chromium headless、1440×900、公式floatuiと同様のANGLE/SwiftShaderによるWebGL2描画。
- 計測開始時2トラック・4 MIDIクリップ・48ノート、Synth×2＋Reverb×1。
- 再生のみ／再生中にノート選択→半音移調→Undoを繰り返す場合を、それぞれ25秒×3回。
- callback統計は直近4,096ブロック（約21.85秒）のリング集計。各試行25秒として前の試行の影響を減らした。
- xrunは累積カウンターの試行前後差。キャプチャ欠落とは別に評価する。
- UIのrAF間隔とLong Taskを観測。クリック遅延はpointerdownから編集revisionの描画完了を自動操作側が確認するまでで、待機・観測のオーバーヘッドを含む。
- ソフトウェア描画／自動操作環境の値であり、ネイティブWKWebView、実GPU、CPAL実機出音のFPSやレイテンシーを示すものではない。
- 大規模セッションや外部プラグインの性能へは一般化しない。


## 再生・編集の性能測定結果

| 操作 | 回 | callback p99 / worst (ms) | xrun増分 | rAF p99 / worst (ms) | 入力反映 median / p95 (ms) | capture欠落 |
|---|---:|---:|---:|---:|---:|---:|
| 再生のみ | 1 | 1.737 / 9.860 | 2 | 27.1 / 163.8 | — | 0 |
| 再生＋移調＋Undo | 1 | 1.008 / 3.070 | 0 | 47.0 / 91.6 | 65.6 / 101.1 | 0 |
| 再生のみ | 2 | 1.610 / 4.131 | 0 | 26.9 / 30.1 | — | 0 |
| 再生＋移調＋Undo | 2 | 0.838 / 4.317 | 0 | 43.5 / 91.1 | 55.8 / 88.7 | 0 |
| 再生のみ | 3 | 1.920 / 5.031 | 0 | 26.9 / 29.8 | — | 0 |
| 再生＋移調＋Undo | 3 | 1.010 / 3.785 | 0 | 43.2 / 80.9 | 61.2 / 96.7 | 0 |

**読み取り:**

- 編集試行では各25秒で25／26／26回の「移調＋Undo」を実行。graph swapは50／52／52回。
- 編集中のrAF p99は43.2〜47.0 msで、再生のみの26.9〜27.1 msより伸びた。50 msを超えるフレーム間隔は各編集試行12〜16回、再生のみでは0〜1回。操作時のフレームの引っ掛かりを改善する余地がある。
- 入力反映中央値55.8〜65.6 ms、p95 88.7〜101.1 ms、最大112.5 ms。ブラウザを完全に操作不能にする停止は観測しなかった。
- メインスレッドのLong Task（50 ms以上）は全試行0。rAFの遅れはLong Taskだけでは説明できない。SwiftShaderによる描画、合成、スケジューリング等を含むため、Reactだけを原因とは断定しない。
- 音声処理p99は予算5.333 ms以内だが、最初の再生のみ試行でxrunが2回、worst 9.860 ms。後の5試行では増加0。常時の性能不足とは断定できない一方、無条件に「音声は安定」とも言えない。
- 編集試行のcallback p99が再生のみより小さいことを「編集すると高速化する」とは解釈しない。graph再構築、ノート状態、再生位相の違いを含む測定であり、実装変更のbefore/after測定ではない。
- 77回の移調＋Undo後、全トラックの内容が測定前と完全一致した。UI最終revisionとbackend revisionの一致も記録した。

詳細は `performance-summary.json`、`performance-table.json`、各試行のJSON/WAV。
CPU/RSS、CDP Performanceメトリクス、rAF生データ、UI revisionも保存した。

## 再生中の追加作曲・画面切替・書き出し

- 後半クリップに4音を**再生中にマウスで追加**。音符の表示確認まで21／23／28／65 ms。
- 完成時は2トラック・4クリップ、アルペジオ16＋20音、ベース8＋8音の計52ノート。
- 追加作曲中のRTキャプチャ: 1,200,384 frames、peak 0.475081、RMS 0.184184、dropped_samples 0、non_finite 0。
- 再生しながらMixer / Device Chain / Piano Roll / Clipを96回切り替え、Zoom in/outも操作。約25秒の追加試行でxrun増分0、rAF p99 29.8 ms、worst 69.6 ms、Long Task 0。キャプチャ1,231,616 frames、peak 0.475081、RMS 0.183571、欠落0。
- UIのExport WAVダイアログからパスを入力して書き出し、`Export Completed!` まで待機。完成音声は `Glass Steps.wav`、48 kHz stereo、18秒（16秒＋tail 2秒）、864,000 frames。peak 0.475081、RMS 0.172974、true peak −6.533 dBTP。
- 完成音声＋6本の比較試行＋追加作曲＋画面切替の計9 WAVを `float-audio-lab analyze --kind full` で検証。すべてnon_finite 0、discontinuities 0、true peak < 0 dBTP。
- 保存時revision 238。終了→再読込後にtracks（全notes/effectsを含む）、tempo、meter、sends、markers、loop終端が一致。未保存変更なし、media issueなし。`reload-verification.json` に記録。

`discontinuities == 0` はツールの検出閾値を超える波形段差がないことを示し、あらゆるクリック音を否定するものではない。NullBackendのxrunと実デバイスでの音切れも同一視していない。

## 再現資料と実行状況

- 制作初期の画面: `02-drawn-melody.png`、`04-bass-drawn.png`。
- 高優先度の選択不具合: `09-production-wrong-target.png`、`production-wrong-target.json`。
- 再生中の追加作曲: `10-ui-composed-answer-notes.png`、`live-composition.json`。
- 小画面: `01-1280x720.png`、`11-small-window.png`。
- 書き出しと完成画面: `12-ui-export-complete.png`、`13-final-composition.png`。
- 性能再現: `ui-performance.mjs`。追加UIシナリオ: `ui-followup.mjs`。どちらも、同ディレクトリの既存制作プロジェクトをrelease headlessで起動し、現在のHTTP URLを指定してproduction-uiをビルドした状態を前提にする。followupは4音を追加するので同じ完成プロジェクトへの繰り返し実行には注意。
- 各UI操作で発行された編集要求: `production-ui-mutations.json`、`followup-ui-mutations.json`。トークンや認証ヘッダーは記録していない。
- 計測用RPCの記録: `measurement-rpc.json`、`followup-measurement-rpc.json`。最終の正常完走結果を採用し、実行準備中のタイムアウトや環境設定ミスを製品不具合には数えていない。
- UI計測snapshotの `selectedTrackId` は `automationHooks.ts:188` で録音arm先を返す実装になっているため、選択不具合の根拠はsnapshotのこの値ではなく、実際のInspector／Device Chain画面とbackendのeffects差分とした。
- `cargo build --release -p float-desktop --bins` と、独立出力先の `vite build` は成功。production buildには500 kB超のchunkとdynamic/static import混在の警告が出た。測定値とは別に記録する。
- 製品コード未変更の探索・性能検証であるため、全workspaceのfmt/clippy/test、npm test、GitHub Actions、ネイティブWKWebView E2Eは未実行。実機オーディオ／GPU、外部プラグイン、主観的試聴も未確認。
- 検証用バックエンド・ブラウザ・UIサーバーは終了し、automation discoveryの削除を確認した。コミット・push・修正実装は行っていない。
