# Linuxでの録音設定と検証

## 録音入力の周期

Linux では **設定 → オーディオ → 入力周期（フレーム）** で `256`（既定）、`512`、`1024` を選べる。プロジェクトを開いている場合は **オーディオ設定を適用**で保存する。起動時のプロジェクトハブでは、選択した時点で保存される。大きい周期は入力欠落を減らせる場合があるが、入力遅延は大きくなる。変更は保存後に開始する次のテイクから有効で、録音中の入力ストリームは変更しない。入力周期だけを変更した場合は出力も開き直さない。出力のバッファー、サンプルレート、チャンネル設定は別項目であり、macOS / Windows の入力、`file:` による入力注入と MIDI も従来どおり。

設定ファイルと既存の `get_app_settings` / `set_app_settings` では `audio.input_period_frames` を使う。旧設定のように項目がない場合、または `null` の場合は `256`。それ以外は上記 3 つの整数のみ有効で、IPC・自動化の設定要求に含まれる無効値は拒否する。ディスク上でこの項目だけが不正な場合は、他の設定を保持して周期を `256` として読み込む。プロジェクトを開いた後に設定ファイルが壊れたり読めなくなったりした場合も、録音開始時はパスやエラーの詳細を含まない警告を出し、周期 `256` で入力を開く。読み込みによってファイルを書き換えることはない。

自動化では `get_app_settings` で取得した設定全体の該当フィールドだけを更新し、`set_app_settings` に `{"settings": <更新後の設定全体>, "apply_audio": false}` を渡せば、出力には何も適用せず保存できる（Tauri の引数名は `applyAudio`）。

これは CPAL の入力バッファー要求値であり、ドライバーが報告する範囲で既存のバッファー交渉が行われる。ALSA の実効周期（対応 PCM の録音中に参照できる `/proc/asound/card*/pcm*c/sub*/hw_params` の `period_size`）、コールバック長、PipeWire のグラフ量子が要求値と一致するとは限らない。比較するときは同じソースとサンプルレートでテイクを分け、入力の停止結果・`capture_gaps`・`dropped_samples` を、出力の backend events や xrun カウンターと分けて記録する。

## 録音の停止

ALSA経由の入力には一時停止できないPCMもある。CPALが `UnsupportedOperation` を返す場合、停止時に入力ストリームを破棄し、入力ワーカーの終了を待つ。次のテイクは新しいストリームを開く。同じストリームの再開には対応しない。他の停止エラーは呼び出し元に返す。録音中の入力エラーや欠落を成功扱いにはしない。入力ストリームの `StreamError` が起きた場合もテイクはコミットせず部分WAVとメタデータ証跡を残すが、真のメタデータ異常（`metadata fault`）とは区別し（種別はロック不要の `AtomicU8` で保持するため、ロックのpoisonでテイクがコミットされることはない。録音中に起きた入力エラーはUIには停止時にのみ表示される）、`AudioErrorKind` に応じた原因を返す（CPALが `Xrun` を報告した場合は入力オーバーランとして伝え、原因不明の `Backend` はオーバーランと断定しない）。

## 仮想入力での回帰試験

物理デバイスや通常のユーザーセッションに接続しない隔離環境を使う。PipeWire、WirePlumber、pipewire-pulseを起動し、ALSAのpulseプラグインを入れ、専用HOMEの `.asoundrc` に `pcm.!default { type pulse }` を定義する。

```sh
pactl load-module module-null-sink sink_name=qa rate=48000 channels=2
pactl set-default-sink qa
pactl set-default-source qa.monitor
FLOAT_TEST_VIRTUAL_INPUT=1 cargo test --locked -p float-engine --lib stop_nonpausable_input -- --ignored
```

この試験は実際にデフォルト入力を開く。上記の隔離環境でのみ実行し、対象が一時停止非対応であることを確認する。コールバックの実行、停止時の解放、再停止、解放後の再開拒否を検査する。

アプリでも `paplay` からステレオのテスト音を送り、`alsa:default` を選んで録音・停止を2回行う。テイクごとにクリップが増え、WAVに信号があること、`capture_gaps` と `dropped_samples` を確認する。出力側のxrun数と入力側の欠落は区別する。
