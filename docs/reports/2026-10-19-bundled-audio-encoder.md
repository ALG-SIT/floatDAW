# 音声エンコーダーの同梱

WindowsとmacOSの配布アプリは、FLAC、MP3、M4A、AACの書き出しに必要なFFmpegを同梱する。利用者による追加インストールは不要である。WAVは従来のRustエンコーダーで書き出す。

## 配布の構成

`npm run bundle`はFFmpeg 9.0.2とLAME 3.100の公式ソースを取得し、固定したSHA-256と照合してビルドする。FFmpegの配布署名は公式の鍵指紋`FCF986EA15E6E293A5644F10B4322F04D67658D8`と一致した。

FFmpegは別プロセスとして実行する。LAMEはエンコード用ライブラリだけを静的リンクし、GPLのデコーダーを無効にする。FFmpegもGPL、version3、nonfree、ネットワークを無効にし、必要なエンコーダー、コンテナ、フィルターに絞る。梱包前に対応形式、ライセンス、OS以外の動的依存、PCMパイプからの4形式の実書き出しを検査する。

Tauriの`externalBin`でFFmpegを本体と同じディレクトリに配置する。macOSでは`Contents/MacOS/ffmpeg`、Windowsでは`ffmpeg.exe`を使う。製品版はPATHや環境変数から別のFFmpegを探さない。debug版は同梱ファイルがない場合に限り開発者の指定やPATHを使う。Windowsの変換プロセスには`CREATE_NO_WINDOW`を指定する。

macOSの最低対応バージョンは11.0とする。LAMEとFFmpegのコンパイル・リンクにも同じ値を指定し、生成したMach-Oの`minos`を検査する。ビルドしたMacのOSバージョンをそのまま配布条件にしない。

ライセンス、対応するソースアーカイブ、SHA-256、ビルドスクリプト、実際のconfigureオプションとコンパイラ情報を`third-party/ffmpeg`リソースへ収める。このディレクトリは梱包ごとに作り直す。About画面にはFFmpegとLAMEの謝辞と資料の場所を示す。Windowsのリリース成果物には同じ資料のtar.gzも含める。

## 受け入れテスト

`scripts/verify_installed_headless.py`は空のディレクトリをPATHに設定して配布アプリを起動する。内蔵音源から4形式を書き出し、完了通知を受け取ってからコンテナを検査する。それぞれを別のプロジェクトへ読み戻し、実際のデコード結果に有限で無音ではないサンプルが含まれることをpeakとRMSで判定する。同梱ソースのSHA-256、FFmpegのビルド設定とライセンスも照合する。

macOSではUnixソケットの購読成功応答、Windowsでは認証付きSSEのHTTP応答を受け取ってから書き出しを開始する。固定時間の待機を購読完了の判定に使わない。

## レビュー

Claude Codeの`claude-opus-5-5`でレビューした。指摘に合わせて、macOSの最低バージョン、非同期書き出しの完了待ち、エラー文言に依存する既存テスト、資料の再生成と照合、Windowsのツール検査、ソースからの再ビルド手順を修正した。

全体の修正確認に続き、イベント待機処理を再レビューした。追加のP1/P2指摘はない。

## 検証結果

macOS arm64で`npm run bundle -- --bundles app`を実行し、`codesign --verify --deep --strict`が成功した。アプリ内のFFmpegは`minos 11.0`で、動的依存は`/usr/lib`と`/System/Library`だけだった。

次の受け入れコマンドが成功した。48 kHz、NullBackend、revision 1のプロジェクトを使い、PATHを空のディレクトリへ切り替えて実行した。読み戻し後のプレビューは各形式384,000サンプルである。

```bash
python3 scripts/verify_installed_headless.py \
  --install-root 'target/release/bundle/macos/Float DAW.app' \
  --output tmp/ffmpeg-bundle/installed-macos-2
```

| 形式 | 読み戻し後のpeak | 読み戻し後のRMS |
| --- | ---: | ---: |
| FLAC | 0.26629 | 0.06148 |
| MP3 | 0.26115 | 0.06145 |
| M4A | 0.28023 | 0.06118 |
| AAC | 0.28023 | 0.06118 |

Windows x64のFFmpegもMinGW-w64 GCC 16.2.0でクロスビルドできた。PEの依存検査はWindows標準DLLだけを検出した。検査出力は約1.6 MBあり、Nodeの既定バッファ上限を超えるため取得上限を16 MiBに設定した。

`npm ci`、`npm run build`、Vitest 85ファイル・818件、梱包スクリプトのNodeテスト21件、`cargo fmt --all -- --check`が成功した。

`cargo clippy --workspace --all-targets -- -D warnings`と`cargo test --workspace -- --test-threads=1`も成功した。修正した`float-media`と`export_and_metronome_tests`は最後に再実行して成功した。

並行ビルド中の通常のworkspaceテストでは、`playback_phase0`の並列描画に関する2件が失敗した。ビルド後にworkspace全体を直列で再実行し、この2件も成功した。両テストの閾値や処理は変更していない。

Windowsの[Release workflow](https://github.com/maluyuu/floatAIDAW/actions/runs/39184053450)は`publish=false`で実行した。GitHubは支払い失敗または利用上限を理由に、ジョブ開始前に停止した。ビルドのstepとログは生成されていない。Windowsの実インストーラー生成・実行検証はこの制限で実行できなかった。macOSの配布受け入れとWindows x64のクロスビルド・依存検査を成功結果として区別する。

## 参照

- [FFmpegの公式配布と署名鍵](https://ffmpeg.org/download.html)
- [FFmpegのライセンスと配布条件](https://ffmpeg.org/legal.html)
- [LAMEのライセンス説明](https://lame.sourceforge.io/license.txt)
- [WindowsとmacOSのビルド手順](../windows_build.md)
