# ACP経由のCodexによる楽曲操作の検証

## 修正内容

外部Partnerの進捗は、Floatのツール実行側から受け取った対象名、操作内容、変更結果を表示する。音量変更では変更前後の値、音声測定では対象トラック、測定時間、LUFS、true peakを示す。モデルの説明文だけを実行結果として扱わない。ACP側の同じMCP呼び出しと審査処理は重複表示しない。

ACPに公開する操作へ、既存の共通Agent APIの楽曲編集、音源選択、ノート読み書き、ミックス操作を追加した。モデルは許可された操作のschemaを取得できる。権限確認、revision検査、CommandBus、破壊的操作の承認は既存の経路を使う。任意ファイルの読み書きや承認の発行は公開しない。

最初のCodex実行では、現在のミックスをレンダーするときに下書き専用の`target`を指定し、引数検証で1回拒否された。`render_preview`の説明とschemaに、現在の曲には`range`だけを渡し、下書きだけが`target`を使うことを明記した。引数検証の条件は維持した。修正後の依頼では、レンダーを含む16件のツール呼び出しが失敗せず完了した。

送信欄のフォーカス枠は外側のcomposerに集約した。textareaのoutline、border、box-shadowを外し、フォーカス時も枠を一重にした。

## 実行条件

- macOS、ローカルのCodexサブスクリプション認証、実際のACP接続。
- 使い捨ての新規プロジェクト。120 BPM、4/4、4小節。
- 実バックエンドは`--no-audio`。NullBackend、48,000 Hz、256 frames。
- 画面はCodex内蔵ブラウザーから実際のReact UIを実バックエンドへ接続した。
- 生成した楽曲と検証出力は`tmp/acp-song-verify/`に保存する。認証情報は成果物へ含めない。

## 楽曲の作成と変更

Codexへ「DrumsとBassの4小節を作り、発音する内蔵音源を設定し、レンダーと個別測定を行う」と依頼した。Codexは`create_midi_part`、`set_track_mix`、`load_factory_drum_kit`、`analyze_audio`、`render_preview`などを呼び出した。ファイル操作やシェルへの要求はなかった。

| 対象 | 実際のプロジェクト状態 |
| --- | --- |
| Drums | 51音符、Float Drums、同梱キット、4小節 |
| Bass | 20音符、Float Synth、4小節、パン中央 |
| 全体 | 2トラック、71音符、8秒、revision 0 → 4 |

作成後にバックエンドを直接照会し、両トラックの音符数、音源、音量とパンを確認した。Undoで0トラックへ戻り、Redoで両トラックの内容が完全に一致した。revisionは4 → 5 → 6となった。

画面から追加依頼を送り、同梱ドラムキットを読み込み直し、Drumsを−8 → −10 dB、Bassを−6 → −9 dBへ変更した。revisionは6 → 9となり、音符は71個のまま維持された。進捗には音量の変更前後、音源変更の対象、変更数、測定結果が表示された。

| 測定対象 | 時間 | True peak | Integrated loudness |
| --- | --- | --- | --- |
| 作成直後の全体 | 8秒 | −11.06 dBTP | −23.87 LUFS |
| 音量変更後の全体 | 8秒 | −13.60 dBTP | −26.65 LUFS |
| 音量変更後のDrums | 8秒 | −19.39 dBTP | −32.25 LUFS |
| 音量変更後のBass | 8秒 | −17.94 dBTP | −27.86 LUFS |

作成直後のマスター出力タップからWAVも取得した。395,264 frames、peak 0.279832、RMS 0.056664、dropped samples 0、非有限値0を確認した。Rustテストと並行していたため、実行中の累積xrun数は3だった。オフラインレンダーと音声出力タップの両方で信号を確認した。実機のオーディオ入出力は検証対象に含めない。

## 品質ゲート

以下のローカルチェックは成功した。

- `apps/desktop`: `npm ci`、`npm run build`、`npm test`
- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `cargo test -p float-tools --test shared_production_contract`（10件）
- 最終の対象名表示の変更後: `cargo clippy -p float-desktop --all-targets -- -D warnings`、`cargo test -p float-desktop --all-targets`、`cargo build -p float-desktop --bins`

GitHub Actions、ネイティブWKWebView固有の表示、Windows・Linuxの実機は対象外。

## 最終の画面照合

最新のバックエンドへ再接続し、画面から「Bassを−8 dBへ変更し、両トラックと8秒の全体を測定」と依頼した。8件すべてのツール呼び出しが完了し、失敗は0件だった。バックエンド照会でもDrums −10 dB、Bass −8 dB、合計71音符、revision 10を確認した。

進捗の「音声の測定 · Drums」「音声の測定 · Bass」に実際の対象名が表示された。全体の8秒レンダーは−25.87 LUFS、−13.06 dBTPだった。再度取得したマスター出力は395,520 frames、peak 0.222278、RMS 0.044995、dropped samples 0、非有限値0で、キャプチャ前後のxrun数は5 → 5（増分0）だった。

フォーカス中のtextareaはoutline `none`、border `0px`、box-shadow `none`、composerは`1px`のアクセント色の枠だった。

| 証拠 | 保存先 |
| --- | --- |
| 最終の画面 | `tmp/acp-song-verify/final-ui.png` |
| Partnerの拡大 | `tmp/acp-song-verify/final-partner.png` |
| 進捗と返答 | `tmp/acp-song-verify/final-ui-proof.json` |
| 枠線のcomputed style | `tmp/acp-song-verify/final-focus-proof.json` |
| 楽曲状態、レンダー、音声出力 | `tmp/acp-song-verify/final-verification.json` |
| 音声出力の解析 | `tmp/acp-song-verify/final-captured-analysis.json` |
| 音声出力 | `tmp/acp-song-verify/codex-song-final.wav` |

音声キャプチャ中、ブラウザーconsoleにReactの`Maximum update depth exceeded`警告が出た。停止後は警告の追加が止まり、編集結果と測定値、画面の操作を維持した。再生中のUI更新経路の調査事項として残す。今回のACP操作ではツールの失敗や音声欠落はなかった。
