# AU/VST3 19インスタンス構成の連携検証（2026-10-01）

## 検証条件

17トラック、7,462ノート、約194秒のプロジェクトで検証した。再ロード・レンダー・RT測定時はrevision 101、最終保存後はrevision 102。外部プラグインはKontakt 15台、Raum AU、Solid Bus Comp AU、Ozone 11 Equalizer VST3、Ozone 10 Maximizer AUの計19インスタンス。

通常の `export_audio` は48 kHz / 24 bit stereo / tail 6秒で完了し、`done=true/error=null/degraded=false/warnings=[]`。出力は193.8126875秒、55,818,122 bytes。FFmpeg測定は−16.1 LUFS-I、LRA 4.4 LU、True Peak −1.3 dBTP相当。clipping / non-finiteは0。証跡: `tmp/song0101/native-export-completion.json`、`delivery-ffmpeg.log`、`artifacts/song0101/delivery-continuity.json`。

## 保存・再ロードとプロセス終了

`tmp/song0101/reload-state.json` はrevision 101の再ロード後の状態を記録する。保存前状態との比較でクリップ、エフェクト、パラメータが一致し、全19外部インスタンスがAvailableだった。最初の制作ランタイム（PID 74250）をshutdownし、子ホスト0台を確認した。PIDは終了所要時間ではない。証跡は `tmp/song0101/final-state-before-reload.json`、`tmp/song0101/reload-state.json`、`tmp/song0101/reload-cpal.log`。

最終ランタイム（PID 84280）のshutdown RPCは0.0068秒、1秒後と追加ps確認でapp/子ホスト残留0。DiagnosticReportsで今回の起動以降のFloat/Kontakt/Raum/Ozone関連の新規レポートは見つからなかった（OSの全障害を否定する保証ではない）。証跡: `shutdown-report.json`、`new-plugin-crash-reports.json`。

これは当該セッションの保存・再ロード・終了結果であり、長時間連続稼働、別プロジェクト、全プラグイン構成での一般的な安定性を示すものではない。

## ミックスとラウドネス検証

マスターのレンダー解析とFFmpeg EBU R128解析で integrated loudness に大きな差が見つかった。同一の `artifacts/song0101/mix1-float.wav` に対し、Float側は -16.896 LUFS、FFmpeg `ebur128=peak=true` は -13.3 LUFSを報告した。一方、true peakはそれぞれ -1.322 dBTP、-1.3 dBFSでほぼ一致した。入力WAVは48 kHz stereo、9,312,000 frames（194秒）。記録: `tmp/song0101/mix1-render.json`、`tmp/song0101/mix1-ffmpeg-analysis.log`。

原因を切り分けるため、3秒・1 kHz・0.1振幅のステレオ合成素材も比較した。dual-monoではFloatが -23.265 LUFS、FFmpegが -20.0 LUFS。左右逆相ではFloatがintegrated loudnessをnull、true peakを -120 dBTPとした一方、FFmpegは -20.0 LUFSを報告した。記録: `tmp/song0101/dualmono-float.json`、`tmp/song0101/dualmono-ffmpeg.log`、`tmp/song0101/antiphase-float.json`、`tmp/song0101/antiphase-ffmpeg.log`。

### 今回再現した解析上の問題

1. **ステレオのラウドネスがチャンネル平均により誤る。** `analyze_interleaved` が全チャンネルをサンプルごとに平均してから loudness を算出している。dual-monoで約3.27 LU低く、逆相では信号を完全に相殺した。BS.1770のステレオ測定は左右を先に波形平均せず、チャンネルごとのK加重エネルギーを適切に合算してゲートする必要がある。対象実装は [`lib.rs`](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-dsp/src/lib.rs:2626) の `analyze_interleaved`、`:2651` の `downmix`、`:2658` の `loudness`。
2. **true peakもdownmix後の信号から算出される。** そのため逆相入力で音声が残る各チャンネルのピークを取り逃がし、今回のfixtureでは -120 dBTPとなった。また、`:2822` の `true_peak_linear` は隣接サンプル間の線形補間を4位相評価する実装で、標準的な帯域制限オーバーサンプリングによるtrue-peak推定ではない。今回の曲ではFFmpeg値と近かったが、逆相fixtureでは不正確さが顕在化した。
3. **最大隣接サンプル差分がチャンネル境界をまたいで計算される。** `float-audio-lab` はinterleaved配列の `samples.windows(2)` を使い、同一フレームのL/RやRから次フレームのLも同じ時間軸上の隣接値として扱う。[`float-audio-lab.rs`](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/src/bin/float-audio-lab.rs:368) の `max_adjacent_step` と `:372` の `discontinuities` は、ステレオ素材でチャンネル間の差をクリック兆候と誤認し得る。チャンネルごとのフレーム内隣接差分を測り、チャンネル境界は除外する必要がある。

これらは解析器の指標に関する問題で、プラグインホストの音声出力異常を直接示すものではない。ただしミックス判断、マスターレベル評価、クリック検出の根拠を誤らせるため、完成マスター評価へ使う前に修正と再検証が必要である。

## 最終レンダーと全曲CPAL検証

### 完成オフライン音声

`render_preview {range:{start_sample:0,end_sample:9312000}}` を実行し、PCMを加工せずfloat WAVへ保存した。全19外部プラグインを含む `fidelity.status=full`、194.0秒、48 kHz stereo。書き出し時間60.872秒。保存・再ロード後のrevision 101を使用した。

- FFmpeg 9.0.1 `ffmpeg -hide_banner -i artifacts/song0101/final-float.wav -af ebur128=peak=true -f null -`：**−16.0 LUFS-I、LRA 4.3 LU、True Peak −1.3 dBTP相当**。
- Float解析は−19.601 LUFS、−1.324 dBTP。前記の解析器不具合があるため、マスター音量の判定には独立測定を使用した。
- チャンネル別sample peak L/R 0.859054/0.859221、non-finite 0、絶対値1以上のサンプル0。
- 0.1秒窓、RMS −55 dBFS未満が0.3秒以上続く区間は191.7秒以降の終端だけ。曲途中の持続的な低音量区間なし。
- 同一チャンネルで隣接差分0.2超は1102件。256位相最大10件/位相平均4.30件（2.32倍）。以前の26倍の位相集中は検出されない。打楽器の過渡音を含むため、この数だけで「クリックなし」や聴取合格を主張しない。
- 最終音声の数値は `tmp/song0101/final-render.json`、`final-ffmpeg.log`、`final-continuity.json`。各区間の音高分布の補助照合は `final-score.txt`。主観的な聴取評価は未実施。

### 全曲リアルタイム（CPAL、buffer 512）

project 48 kHz / device 96 kHz、実効buffer 512、resamplingあり。実行手順は `python3 tmp/song0101/validate_rt.py`。19外部プラグイン、17トラック。

| 壁時計（秒） | 曲位置（秒） |
|---:|---:|
|20.001|20.000|
|60.003|60.005|
|90.003|90.011|
|130付近|130.000|
|175付近|175.003|
|194付近|194.000|

90秒時点の明示保存は0.041秒で再生継続。capture 9,324,800 frames / 194.267秒、dropped 0、non-finite 0、peak 0.859269。device xrun差分0、全19台はcheckpoint/終了時にAvailable。

**RT品質はFAIL**。sandbox underrunは合計207件増加。さらに、同じ−55 dBFS・0.3秒基準で53.7–54.6秒、75.2–76.2秒、116.3–117.2秒に持続的な低音量区間を検出（先頭capture latencyと音源の非決定性はあるが、オフライン全曲では検出されない）。壁時計と曲位置、device xrun、Available healthだけでは実出力を保証できない。締切不足、同期/回復、ベンダーの動作やライセンス状態などの切り分けは未完了で、ホスト起因と断定しない。

証跡: `tmp/song0101/full-rt-report.json`、`rt512-continuity.json`、`artifacts/song0101/full-rt.wav`。追加buffer 1024の全曲比較結果を次節に記載。

### 全曲リアルタイム（CPAL、buffer 1024）

同一project・deviceで `python3 tmp/song0101/validate_rt.py 1024` を実行。実効buffer 1024 / device 96 kHz / project 48 kHz。壁時計194.004秒に対し曲位置194.005秒。各checkpointの最大差は約0.012秒で、90秒の保存は0.039秒。

- capture 9,323,520 frames / 194.240秒、peak 0.859145、dropped 0、non-finite 0。
- device xrun差分0、19台合計sandbox underrun差分0、全19台Available。
- −55 dBFS・0.3秒基準の低音量区間は192.9秒以降の末尾のみ。512で見られた曲途中の区間は検出されなかった。
- 隣接差分0.2超1049件、256位相最大/平均比2.20倍。位相集中の再発なし。ただし聴取によるクリック評価は未実施。
- **この1回の測定条件に限りRT数値ゲートPASS**。512の不具合を修正したとは扱わず、バッファ条件の変更による結果として保存する。512での原因特定・改善は今後の課題。19台構成を開く際は1024を再生条件として推奨する。

証跡: `tmp/song0101/full-rt-1024-report.json`、`rt1024-continuity.json`、`artifacts/song0101/full-rt-1024.wav`。

## 既報のホスト課題との関係

Kontaktの初回ロード、状態復元、リアルタイム再生中の保存、オフラインレンダー、編集ウィンドウ、サンドボックス終了、macOS署名などの課題は [2026-10-01-plugin-song-production-issues.md](/Volumes/FastSSD02/dev/floatAIDAW/docs/reports/2026-10-01-plugin-song-production-issues.md) に過去の発見と対応状況が記録されている。本song0101の作業で同じ現象を再現したとは扱わない。本回の再ロード一致・Available状態・子ホスト終了記録も、過去の未解決項目すべてを解消した証拠とはしない。

## 品質ゲートの範囲

- 実音源: AU/VST3 Kontaktのload、19台Available、vendor params取得・変更、個別bypass、保存/再ロード、offline全曲、通常export、CPAL全曲×2、終了・クラッシュレポートを確認。
- UI: mock=falseの実React/Chromiumを実backendに接続。17トラック、revision 102、停止位置0がbackendと一致、snapshot.errors=[]。consoleはprojection/resyncログでerror項目なし。native WKWebView/ベンダーのウィンドウ操作は今回未実施。
- 元の検証では報告Markdownのみを編集した。DAW実装の修正は行っていないため、cargo/npm/CIの再実行は今回の成果物確認とは別で未実施。解析器fixtureは実release binaryで再現したが、修正後の回帰テストではない。
- GitHub Actions、インストール済み署名bundleの起動、別音声デバイス、低buffer、ユーザーによる主観的聴取は未検証。

## 問題点の優先順位

| 優先度 | 問題 | 今回の状態 |
|---|---|---|
| High | 19台構成のCPAL buffer 512でRT出力が途切れる。device xrun 0 / Availableでも出力不良を隠す | 実全曲で207 sandbox underruns・曲途中の低音量区間。1024では再発せず。原因と512での改善は未解決 |
| High | LUFS/True Peak/無音検出がstereo平均後の信号を使い、位相差で誤る | 逆相fixtureでLUFS null / TP −120、FFmpegは−20.0。実装は未修正 |
| Medium | 隣接差分/不連続の解析がinterleavedのチャンネル境界を混ぜる | 逆相fixtureのmax_adjacent_step .199951、実同チャンネルの最大差は約.013031。誤検出可能 |
| Low | NIの外部parameter metadataが0〜1・単位空欄で、ms/dB等を読めない | vendor側の公開値/ホスト表現の制約。automationで意図した物理設定を検証しにくい |
| 未確認 | 既報の署名/TCC、native window操作、cycle範囲等 | 過去報告に残る制約。今回のheadless成功で解消扱いにしない |

オフライン出力の数値と実機RTの結果は区別する。実機RTは1024での今回の数値ゲートに限りPASS、512はFAIL。聴取による音楽性やクリック評価を数値ゲートと混同しない。
