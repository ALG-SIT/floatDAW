# 音声処理・MIDI編集・制作UIの修正

## MIDIの座標と録音

MIDIの分割と先頭トリムでは、元の `local_start` を差し引いてノートとイベントをクリップ内のゼロ起点へ移し、編集後の `local_start` もゼロにする。エンジンが同じオフセットを再び差し引くことを防ぐ。保存schemaは変更しない。

RTイベントのNoteOn/Offは、対象トラックの内蔵音源と外部音源へ送る。試聴も外部音源のノート送信経路を使う。DrumSynthとSamplerのパッド・ゾーンの96パラメータには固定のRT識別子を割り当てる。Audio Unitにも専用のRT識別子とパラメータ文字列との対応を追加する。

ハードウェアMIDI入力ではProgram ChangeとChannel Pressureを2バイトメッセージとして受け取る。録音とモニタリングは独立した固定長キューで受け、モニタリングは非RTの処理から発音イベントを送る。プロジェクトのrevisionや編集履歴は変えない。録音イベントは100万件まで保持し、上限を超えた分は破棄数へ加算する。モニタリングのキューがあふれたときは保留イベントを捨て、重複ノートとsustainを解除する。監視は再armで再開する。互換性のため、MIDIのイベント破棄数も既存の `dropped_samples` フィールドで返す。

## DSPとメディア再生

3バンドEQは、180 Hzのlow shelf、指定した中心周波数のpeaking、8 kHzを基準とするhigh shelfを直列に通す。係数の計算をパラメータ更新にまとめ、内蔵DSPとRTプラグインでRBJ係数を共有する。中域を120 Hzへ下げても帯域を差し引く構造にならない。従来のEQとは周波数特性が変わるため、保存された同じゲイン設定でも音は変わる。

PolySynthは、ボイスの初期化を終えてからノートを公開する。描画と更新の競合には待機しない所有権取得と、世代番号に結び付けたrelease/resetを使う。ゼロsustainのボイスを解放し、ボイスを奪うときは短いフェードで直前の出力を減衰させる。音程・ピッチベンド・出力ゲインを更新時に計算し、フィルタの指数関数と正接は生成時に作った表から補間する。

Saturatorのドライ側にも、ウェット側と同じ補間・平均化フィルタを通す。単純な1サンプル遅延では、周波数によって変わる位相差をそろえられないためである。

ストリーミングの先読み窓はクリップごとに持ち、音源のmmapと先読みworkerを共有する。逆再生の開始位置もグラフ生成時に読み込む。同じ音源の異なる箇所を同時に読むクリップ同士で、要求位置を上書きしない。RT側は固定長のatomicバッファだけを読む。workerは短い周期で要求を確認し、窓の更新が必要なときだけコピーする。

ピッチ変更と時間伸縮は、リサンプル1回と目標長へ合わせるWSOLA1回で処理する。グラフ生成時の結果は、音源の識別情報、範囲、サンプルレート、チャンネル数、ピッチ、伸縮率をキーとするLRUキャッシュへ保存する。保持上限は64件・256 MiBで、大きい結果は保持しない。

## MLワーカーの入力と保持上限

埋め込みモデルの入力はmono waveformの `[1, samples]` とする。固定幅のモデルでは音声全区間を窓に分け、末尾をゼロで埋めて推論結果を実サンプル数で重み付け平均する。末尾の短い窓はゼロ埋めの影響を受ける。動的幅のモデルには全区間を渡す。チャンネルを平均してmonoへ変換し、非有限値と不正なチャンネル数を拒否する。モデル固有の特徴量抽出やサンプルレート変換はこのAPIの呼び出し側が担う。

埋め込み結果は128件・16 MiB、実行プロバイダの対応表は128件まで保持する。ONNXセッションは8件まで、元モデルファイルの合計は512 MiBまで保持する。単一モデルファイルは256 MiB、デコードする音声は32 Miサンプルまで受け付ける。ファイル長を読み込み前に検査する。これらは入力とキャッシュの上限であり、ONNX Runtimeの内部作業領域の使用量はモデルに依存する。

古典的なデノイズは `ClassicalNoiseGate`、分離は `MidSideTwoStem` のまま、処理方式を出力に含める。Mid/Side分離のステム名は `mid` / `side` とする。ボーカル分離のモデルは追加しない。以前の `vocal` / `accompaniment` というラベルを使う呼び出し側は、ステム名を更新する必要がある。

## 制作UI

ピアノロールは鍵盤・ノートの試聴と、ノート・MIDIイベントのコピー、カット、貼り付けを提供する。貼り付けるグループ内の時間差を保つ。表示範囲のノート、鍵盤、グリッドを描画し、プレイヘッドの更新を編集部分の描画から分ける。ベロシティ編集は空白で開始せず、選択した和音の音量差を保って変更する。

MIDIクリップのインスペクタにはMuteを表示し、音声専用のGain/Fadeを隠す。Normalizeは左右両チャンネルの最大ピークを使う。クリップの値をUndoや外部操作で変更したときは、入力欄もその値へそろえる。

オートメーションの右クリックメニューからLinear、Hold、Bezierとtensionを選び、削除も同じメニューで行う。`SetAutomationCurve.expected` にメニューを開いた点を渡し、別の点へ入れ替わっていれば拒否する。既存の呼び出し側はこの省略可能フィールドを追加せずに使える。表示端の線は曲線の補間値に合わせる。`preview_automation_value` は既存の有効なレーンだけを対象にし、ドラッグ中にTouch、終了時にTouchEndを送る。確定した編集はCommandBusへ送る。

プラグインのオートメーション候補はパラメータmetadataも参照する。Sendの表示、編集中の値、確定とキャンセルは、送受信ポートを含むキーで区別する。

## 検証

ローカル検証はmacOS、stable Rust、Python 3.13.5で実行した。GitHub ActionsのPython 3.12とLinuxでの検証は公開後に実行する。

| コマンド | 結果 |
| --- | --- |
| `npm ci`、`npm run build`、`npm test` | 成功。Vitest 758件、sidecar 11件 |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功、warning 0 |
| `cargo test --workspace` | 1457件成功、16件ignored |
| `training_venv/bin/python -m pytest training` | 11件成功、1件skipped |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 成功 |
| `scripts/agent_accept.sh` | 成功。48 kHz、48640 frames、peak 0.5、rms 0.353586、dropped 0、non-finite 0、discontinuities 0 |
| `scripts/plugin_degrade_matrix.sh` | 15条件成功。各条件のpeak 0.5、dropped 0、non-finite 0 |
| workspace内の `golden_render_0082` | 3件成功、参照WAVの更新なし |

ignored/skippedは成功件数に含めない。実機MIDI、実オーディオ機器、ネイティブWKWebViewの確認は実行していない。

### 実バックエンドとピアノロール

検証専用プロジェクトへ `floatctl apply_batch` でMIDIトラック1本、Float Synth、7ノートを作成した。`floatui snapshot` とバックエンドはいずれもrevision 1で、表示のエラーは0件だった。タイムラインの装飾用領域はpointer-eventsを無効にしているため、検証ではその領域を一時的に入力対象にして選択し、元へ戻した。

`floatui click '.keyboard-key[data-key="64"]'` で試聴し、`floatctl capture ... --seconds 0.5` と `float-audio-lab analyze` でマスター出力を保存・解析した。48 kHz、24576 frames、peak 0.229627、rms 0.075716、dropped 0、non-finite 0である。NoteOff後の0.2秒のcaptureは10240 frames、peak/rms 0で、revisionは1のままだった。

画像は `tmp/review-ui/piano.png`、音声と解析結果は `tmp/review-ui/`、headless受け入れの数値は `tmp/review-agent-accept/` に保存した。これらの生成物はコミットしない。

### EQ処理時間

同じMacで、変更前の `7d24ca1` と変更後を交互に5回測定した。条件はdebug profile・DSP opt-level 3、48 kHz、stereo、512 frames/block、1トラック・EQ 1個、256 blocks/回、全バンド0 dBである。各回の前に8 blocksを処理した。

オフラインEQの1 blockあたり中央値は、変更前1.663 μs、変更後2.051 μsだった。3段のbiquadは従来の1次フィルタより計算量が増える。この測定はオフラインEQの処理だけを比較し、RT EQの係数キャッシュやPolySynth、WSOLAの速度差を示さない。測定値は `tmp/review-throughput-comparison.json` にある。
