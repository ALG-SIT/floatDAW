# PR #38のレビュー修正と検証

PR #38のプリセット保存とステム書き出しを修正した。音色の取り違え、不正なファイルによる過大なメモリ確保、Agentの権限を越えた状態取り込みを防ぐ。Audio/MIDIステムはソロで消えた経路を除き、Busステムは選択したBusへ流れる経路とMaster処理だけを停止判定の対象にする。

## 修正

- NKSのチャンク長は、64 MBの上限とファイルの残りの長さを確かめてから確保する。VST3プリセットのテーブルと状態の範囲は、加算・乗算を検査してから読む。
- 保存・読み込みのエラーは固定の文面で返し、プロジェクトやblobのパスをモデルへ送らない。
- バンドルのパスで記録された旧VST3 IDは、カタログのクラスIDへ変換する。候補がない場合や複数ある場合は拒否する。
- 音色保存は、対象・形式・同名ファイルを先に検査する。状態の取り込みにはAgentの権限、actor、source、action ID、runのUndo groupを渡す。保存結果のrevisionと状態参照を読むsnapshotのrevisionが違う場合は拒否する。
- 音色保存は`expected_revision`を必須とし、Serviceが取り込み前と反映前にrevisionを確認する。競合を拒否した保存は、状態やproduction metadataを書き換えず、音色ファイルを作らない。通常のUI保存は従来の順序を保つ。
- AIの応答は、ストリーミングの1フレームを8 MiB、応答全体と通常のJSON・HTTPエラー本文を64 MiBまでにする。長さと累計を追加前に検査し、区切りや終了が来ない応答でもメモリを増やし続けない。待ち時間の制限は追加しない。
- 状態の取り込みは既存のmaintenanceを使う。監査記録にrunのUndo groupを残し、独立したUndo項目は追加しない。
- プラグインの編集画面は、子プロセスが成功を返した後にだけ「開いた」と記録する。
- ミュートしたBus・Masterは書き出しを止めない。Busステムでは、対象外のプラグインを準備の待機、reset、描画途中の失敗の判定からも除く。有効なプリフェーダーセンドとプラグイン入出力の経路は追跡する。
- ステムはすべての描画が成功してから出力先へ移す。途中の失敗や取消では既存の出力を保つ。移動に失敗した場合も、移動済みの出力を元に戻す。別のプロセスが出力を置き換えた場合はそのファイルを保ち、元の出力を一時フォルダのバックアップに残す。公開中の取消にも同じ処理を使う。公開前にハードリンクの対応を調べ、非対応の出力先では既存ファイルを動かさず停止する。
- 起動前の設定管理関数をE2E構成でもコンパイルする。製品用のcommand handlerだけをE2E構成から除く。

`save_plugin_preset`の引数へ必須の`expected_revision`を追加した。Command、project schema、automation RPC、RTのメモリ確保は追加していない。描画途中の失敗を絞る処理は、確保をせずに既存のルートをたどる。

既存の間接依存`same-file 1.0.6`（MIT／Unlicense）をEngineから直接使う。巻き戻すファイルが公開時と同じファイルであることをmacOS・Linux・Windowsで調べ、別のプロセスが置き換えた出力を消さないためである。使用箇所は非RTのファイル公開処理だけで、新しいパッケージはlockfileへ増えない。バイナリサイズは測定していない。

## 検証

| コマンド | 結果 |
| --- | --- |
| `cargo test -p float-engine --lib stem_` | 成功。10件。実書き出しの後半失敗・取消、公開の失敗・取消・他プロセスによる置換を含む |
| `cargo test -p float-engine --lib revision_fenced_save` | 3件成功。捕捉前・捕捉中の競合拒否と正常保存 |
| `cargo test -p float-desktop --lib sound_save`、`stream_frames_` | 3件と4件成功。sidecar保持、Partnerのrevision設定、分割・過大・終了しない応答を含む |
| `cargo test -p float-desktop --test ai_provider_tests` | 57件成功、ignored 3件。HTTP応答の上限と不正JSONの拒否を含む |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace --no-fail-fast` | 成功。出力の合計1,433件、失敗0、ignored 16件 |
| `cargo test -p float-desktop --lib` | 最新の修正で365件成功、失敗0、ignored 1件 |
| `cargo build -p float-desktop -p float-tools --bins` | 成功。受け入れ試験はこの製品構成のバイナリを使用 |
| `cargo check -p float-desktop --all-targets --features e2e` | 成功 |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 成功 |
| `npm ci`、`npm run build`、`npm test` | 成功。Vitest 742件、補助スクリプト11件成功 |
| `plugin_degrade_matrix.sh --work /tmp/float-pr38-accept-next/degrade --keep` | 15通り成功。全出力のpeak 0.5 |
| `scripts/agent_accept.sh --work /tmp/float-pr38-accept-next/agent --keep` | 成功 |

`plugin_degrade_matrix.sh`は、終了処理だけを`pkill`から各試験プロジェクトの`floatctl shutdown`へ置き換えたコピー（`/tmp/float-pr38-degrade.sh`）を使った。検査本体は同じである。試験後に`float-desktop`と`float-plugin-host`の残留はなかった。

ヘッドレスの出力は48 kHz、ステレオ、48,896フレーム。peak 0.5、RMS 0.35356、欠落サンプル0、非有限値0、不連続0だった。音声と数値は`/tmp/float-pr38-accept-next/agent/capture.wav`、`capture.json`、`analyze.json`にある。

製品バイナリでも`floatctl launch --new-project --no-audio --http-port 0`、`import_media_new_track`を2回、`export_audio`を2回実行した。各ステムを`float-audio-lab analyze`で測り、4出力すべて48 kHz、24,000フレーム、peak 0.5、非有限値0だった。2回目は出力のファイル識別子が変わったことも確認した。一時フォルダとruntimeの残留はなく、`floatctl shutdown`で終了した。手順は`/tmp/float-pr38-stem-runtime-next-check.py`、証拠は`/tmp/float-pr38-stem-runtime-next/`にある。

GitHub Actionsのrun `38259288913`と`38264213905`は課金・支出上限の理由でジョブが開始しなかった。注記は `The job was not started because recent account payments have failed or your spending limit needs to be increased`。ローカル検査の成功とActionsの失敗を分けて扱う。

exFATの試験用イメージ作成はOSの`Operation not permitted`で実行できなかった。ハードリンク非対応のエラーを注入し、既存出力が移動されず一時フォルダだけが消える回帰を実行した。

Windowsのビルド、WKWebViewのE2E操作、外部音源の実機制作は、この修正では実行していない。今回の画面側ソース変更はない。

会話ログのパスに関するP2（4249871668）は、ADR-0110の「利用者の文章をパスも含めて残す」に従い、利用者が書いた本文を保持する。認証情報と内部で生成したエラーのパスは伏せる。精錬の取消に関する4249871681は、下表の4244302277と同じ課題である。

## 後続課題

引き継ぎのマージ基準に従い、以下のP2を後続課題とする。

| レビュー指摘ID | 修正する内容 |
| --- | --- |
| 4244302277 | 精錬の取消をvalidation後とDraft作成の直前・待機中にも確認する |
| 4244302284 | 精錬のエラーを分類し、外部サービスの生の文面を画面へ出さない |
| 4244302289 | Geminiの署名付きtext partへ後続のdeltaを結合しない |
| 4244302292 | Partnerを止めた後も完了したactivityを残す |
| 4244347864 | LM Studioのreasoning itemを次のtool turnへ渡す |
| 4244347867 | Ollamaのthinkingを次のtool turnへ渡す |
| 4244347869 | 音源カタログの読み取りを「音源を選んだ」と表示しない |
| 4249644003 | WindowsのVST3キャッシュを一時フォルダではなくapp-dataに保存する |
| 4249644010 | Windows・Linuxのプリセット探索先とNative Instrumentsの登録情報を読む |
| 4249321533 | 音色保存の成功をPartnerの編集結果として記録し、同じ保存を再試行しない |
| 4249321540 | 短いIDの展開をIDの引数へ限定し、トラック名や音色名を変えない |
| 4249013969 | オフライン準備のCPU使用率に通常のDSP処理が混ざる場合の120秒待機を短くする |

新しいビルドでは、設定画面でプラグインを一度再スキャンする。VST3のスキャン結果を設定フォルダへ移したためである。
