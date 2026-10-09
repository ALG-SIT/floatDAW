# UI操作による作曲・再生性能の検証 — 2026-09-07

対象: `6d5afb661114efb3bbe7f191a29c5a6069ee4a6a`。製品コードは変更していない。
ブラウザのマウス・キーボードで曲を制作し、再生性能を測定した。

## 制作と検証経路

「Glass Steps」: 120 BPM、4/4、8小節。内蔵Float SynthのPluck音色による
アルペジオと、Bass音色によるベース。アルペジオにReverbを挿入した。

以下はすべて実UIの操作で行った。プロジェクト状態をAPIで直接作成する方法は使っていない。

- 新規開始画面で「Make a beat」をクリックして音源と4小節クリップを作成する。
- ピアノロールで16音をマウス入力する。別のInstrumentトラックへ8音のベースを描き、各ノート末尾をドラッグして0.5→1.5拍へ伸ばす。
- インラインでトラック名を変更し、Bass / Pluckプリセットを選択し、Reverbを追加する。
- タイムラインの右クリックメニューから各クリップを複製し、8小節に拡張する。
- ルーラーをドラッグしてループ範囲を設定する。保存し、再生中にノートを選択して半音移調し、Undoする。

起動・終了、状態照合、RT出力キャプチャ、性能カウンター取得だけに `floatctl` を使用した。
UI操作はPlaywrightの実pointer／keyboard入力である。DOMイベントの合成や、プロジェクトを書き換えるpage.evaluateは使っていない。
DOM／自動操作のsnapshotは、位置・表示・revision・性能の観測にのみ使用した。

主な成果物: `artifacts/ui-composition-20260907/`（Git管理対象外）。
プロジェクト: `GlassSteps.floatproj`。

## 確認した不具合

### P1: 選択したクリップとDevice Chainの編集対象が一致しない

再現手順:

1. Glass arpeggioのトラックを選択し、Device Chainを開く。
2. Round bassの**タイムラインクリップ**をクリックする。
3. InspectorはRound bassへ切り替わるが、Device ChainにはGlass arpeggioのSynthとReverbが残る。
4. `+ Add Effect → Chorus` を選ぶ。
5. `query_state` では、Glass arpeggioにChorusが追加され、Round bassには追加されない。

入力対象を取り違えたまま音作りしてしまう。
証拠は `wrong-device-target.json`、`05-loop-error-device-mismatch.png`、`06-wrong-chorus-target.png` に保存した。production UIとreleaseでも再現し、`production-wrong-target.json` と `09-production-wrong-target.png` に追加記録した。

コード上、`App.tsx:3150` のクリップ選択はクリップIDのみを更新し、トラック選択は更新しない。
Device Chainの挿入先は `App.tsx:3356` の `selectedTrack.track_id` である。
この別々の選択状態が原因と考えられる。クリップ選択時に対象トラックを揃えるか、
Device Chainに現在の編集対象を明示して切り替える導線が必要。

### P1: ループ範囲のドラッグ終端が、マウスを離すタイミングで変わる

ルーラーの同じ開始位置から同じ終端まで20ステップでドラッグする。
終点ですぐ離す場合と、120 ms待って離す場合を交互に各3回、production UIとreleaseバックエンドで比較した。

`production-loop-trials.json` が最終の再現記録である。意図した終端とseek位置は768,000 samples。
待ちなしでは691,328／652,992／614,656 samplesに確定した（3/3で失敗）。120 msの待機では3/3で768,000 samplesに一致した。最大で153,344 samples（約3.195秒）、意図した終端より短い。
制作時のdebug UIでも同じ不具合を確認した（`ui-created-debug.json`）。

`Timeline.tsx:625` はpointer moveの終端をReactのstateに設定する。
`Timeline.tsx:685` のpointer upは、そのstateを読み取ってcommitしている。
pointer up自身の座標を確定値にしていないことと、観測した取りこぼしが整合する。
これは単にループ表示が遅れる問題ではなく、保存される実際のループ範囲が変わる問題である。

### P2: 範囲未設定でループボタンを押すと、説明のない内部エラーが表示される

曲・クリップがある新規プロジェクトで、範囲を作る前に「Toggle Loop」をクリックすると、
`enabled project loop must have loop_start < loop_end` が表示され、ループは有効にならない。
既存の選択クリップ／全曲から初期範囲を作るか、範囲をドラッグするよう案内する必要がある。
`App.tsx:1694` は0〜0の範囲をそのまま有効化している。
画像 `05-loop-error-device-mismatch.png` に記録した。

### P2: ホイール操作でpassive listenerのエラーが繰り返し出る

タイムライン上で実際のマウスホイール操作を行うと、
`Unable to preventDefault inside passive event listener invocation.` が記録される。
`Timeline.tsx:533` がReactのonWheelで常に `preventDefault()` を呼んでいる。
この時点で音声停止やデータ損失は観測していない。ログの汚れと、既定動作の抑止が機能しない問題として扱う。

### P2: 1280×720でピアノロール下部が画面外にはみ出す

production UIを1280×720に変更すると、ピアノロールとCC・PBレーンの下端がy=733となり、ウィンドウ高720を13 px超える。ステータスバーの上端y=693より40 px下まで伸びている。初回の作曲画面でも同じはみ出しを観測した。
`11-small-window.png` と `followup-ui-results.json` のsmallWindowに矩形を保存した。小さい画面では、エディターの高さ配分と最小高を調整する必要がある。

## 測定条件と制約

- Apple M4 Max、64 GiB RAM、macOS 27.0、arm64。
- `cargo build --release -p float-desktop --bins` 成功。
- UIはViteのproduction buildである。既存のdistは使わず、専用の出力先へビルドした。
- 48 kHz、256 frames。1ブロック予算は5.333333 ms。NullBackendの実時間再生と、RTマスター出力のタップ。
- Chromium headless、1440×900。公式floatuiと同様に、ANGLE/SwiftShaderでWebGL2を描画。
- 計測開始時は、2トラック、4 MIDIクリップ、48ノート、Synth×2＋Reverb×1。
- 再生のみの場合と、再生中にノート選択→半音移調→Undoを繰り返す場合を、それぞれ25秒×3回ずつ測定した。
- コールバック統計は直近4,096ブロック（約21.85秒）のリング集計。各試行は25秒とし、前の試行の影響を減らした。
- xrunは累積カウンターの試行前後の差。キャプチャ欠落とは別に評価する。
- UIのrAF（requestAnimationFrame）間隔とLong Taskを観測した。クリック遅延は、pointerdownから編集revisionの描画完了を自動操作側が確認するまでの時間であり、待機と観測のオーバーヘッドを含む。
- ソフトウェア描画と自動操作環境の値である。ネイティブWKWebView、実GPU、CPAL実機出音のFPSやレイテンシーを示すものではない。
- 大規模セッションや外部プラグインの性能には一般化しない。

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

- 編集試行では、各25秒で25／26／26回の「移調＋Undo」を実行した。グラフの差し替えは50／52／52回。
- 編集中のrAF p99は43.2〜47.0 msで、再生のみの26.9〜27.1 msより長い。50 msを超えるフレーム間隔は、各編集試行で12〜16回、再生のみでは0〜1回だった。操作時のフレームの引っ掛かりには改善の余地がある。
- 入力反映の中央値は55.8〜65.6 ms、p95は88.7〜101.1 ms、最大は112.5 ms。ブラウザを完全に操作不能にする停止は観測しなかった。
- メインスレッドのLong Task（50 ms以上）は全試行で0だった。rAFの遅れはLong Taskだけでは説明できない。SwiftShaderによる描画、合成、スケジューリングなども含むため、Reactだけを原因とは断定しない。
- 音声処理のp99は予算5.333 ms以内だった。ただし、最初の再生のみ試行ではxrunが2回、worstは9.860 ms。後の5試行では増加は0だった。常時の性能不足とは断定できない。一方で、音声が常に安定しているとも言えない。
- 編集試行のcallback p99が再生のみより小さいことを、「編集すると高速化する」とは解釈しない。graph再構築、ノート状態、再生位相の違いを含む測定であり、実装変更のbefore/after測定ではない。
- 77回の移調＋Undoの後、全トラックの内容は測定前と完全に一致した。UIの最終revisionとbackendのrevisionの一致も記録した。

詳細は `performance-summary.json`、`performance-table.json`、各試行のJSONとWAV。
CPU／RSS、CDP Performanceメトリクス、rAFの生データ、UI revisionも保存した。

## 再生中の追加作曲・画面切替・書き出し

- 後半クリップに4音を**再生中にマウスで追加**した。音符の表示確認まで21／23／28／65 ms。
- 完成時は2トラック・4クリップ。アルペジオ16＋20音、ベース8＋8音の計52ノート。
- 追加作曲中のRTキャプチャ：1,200,384 frames、peak 0.475081、RMS 0.184184、dropped_samples 0、non_finite 0。
- 再生しながらMixer / Device Chain / Piano Roll / Clipを96回切り替え、Zoom in／Zoom outも操作した。約25秒の追加試行では、xrun増分0、rAF p99 29.8 ms、worst 69.6 ms、Long Task 0。キャプチャ1,231,616 frames、peak 0.475081、RMS 0.183571、欠落0。
- UIのExport WAVダイアログからパスを入力して書き出し、`Export Completed!` まで待機した。完成音声は `Glass Steps.wav`、48 kHz stereo、18秒（16秒＋tail 2秒）、864,000 frames。peak 0.475081、RMS 0.172974、true peak −6.533 dBTP。
- 完成音声、6本の比較試行、追加作曲、画面切替の計9 WAVを `float-audio-lab analyze --kind full` で検証した。すべてnon_finite 0、discontinuities 0、true peak < 0 dBTP。
- 保存時のrevisionは238。終了後に再読込すると、tracks（全notesとeffectsを含む）、tempo、meter、sends、markers、loop終端が一致した。未保存の変更はなく、media issueもない。`reload-verification.json` に記録している。

`discontinuities == 0` は、ツールの検出閾値を超える波形の段差がないことを示す。あらゆるクリック音がないことを示すものではない。NullBackendのxrunと実デバイスでの音切れも、同一視していない。

## 再現資料と実行条件

- 制作初期の画面: `02-drawn-melody.png`、`04-bass-drawn.png`。
- 高優先度の選択不具合: `09-production-wrong-target.png`、`production-wrong-target.json`。
- 再生中の追加作曲: `10-ui-composed-answer-notes.png`、`live-composition.json`。
- 小画面: `01-1280x720.png`、`11-small-window.png`。
- 書き出しと完成画面: `12-ui-export-complete.png`、`13-final-composition.png`。
- 性能の再現: `ui-performance.mjs`。追加UIシナリオ: `ui-followup.mjs`。どちらも、同じディレクトリの既存の制作プロジェクトを使い、release headlessで起動する。現在のHTTP URLを指定し、production UIをビルドした状態で実行する。followupは4音を追加するため、同じ完成プロジェクトに繰り返し実行すると音が増える。
- 各UI操作で発行された編集要求: `production-ui-mutations.json`、`followup-ui-mutations.json`。トークンや認証ヘッダーは記録していない。
- 計測用RPCの記録: `measurement-rpc.json`、`followup-measurement-rpc.json`。採用したのは最後まで完走した結果。実行準備中のタイムアウトや環境設定の不備は、製品の不具合に数えない。
- UI計測snapshotの `selectedTrackId` は、`automationHooks.ts:188` で録音arm先を返す実装である。そのため選択不具合の根拠にはせず、実際のInspector／Device Chain画面とbackendのeffects差分を根拠とした。
- `cargo build --release -p float-desktop --bins` と、独立出力先の `vite build` は成功。production buildには500 kB超のchunkとdynamic／static importの混在による警告が出た。測定値とは別に記録する。
- 製品コードを変更しない探索と性能検証であるため、全workspaceのfmt／clippy／test、npm test、GitHub Actions、ネイティブWKWebView E2Eは実行していない。実機オーディオ、GPU、外部プラグイン、主観的な試聴も確認していない。
- コミット、push、修正実装は行っていない。
