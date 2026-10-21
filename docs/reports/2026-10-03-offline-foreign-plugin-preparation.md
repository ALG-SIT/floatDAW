# 外部楽器のコールドなオフライン準備（2026-10-03）

決定: [ADR-0098](../adr/0098-offline-foreign-plugin-preparation.md)。[ADR-0094](../adr/0094-plugin-production-lifecycle.md) を改訂する。

## 原因と対照実験による証拠

オフラインのキャッシュは、サンドボックスの健全性とハートビートを確認し、ステージングを再構築し、プロセッサをリセットした。その直後に、選択された範囲を実時間より速く消費していた。

サンドボックスの READY は、ベンダーのサンプルやプリセットの読み込みが完了したことを示す信号ではない。そのため、前回の報告で成功したリアルタイムの Massive X の音声は、コールドなオフラインの準備完了を証明しない。ここで使った保存済みの Bassy Circuit プロジェクトは、MIDI トラック1本、revision 15、blob `d9d97ea1f9c3eb5aadddb882ea4b8b3356d9d770d4597976e856a7baed05b98b`。

同じ条件のリリース版の対照実験では、新しい処理専用の VST3 リセットは維持し、`OFFLINE_WARMUP` だけを一時的に0にした。新しいヘッドレスのランタイムで、そのプロジェクトのコピーを開いた。最初のプレビュー（192000 frames）は 0.53 秒で完了し、ピーク 0、RMS 0、-120 dBTP、全範囲が無音だった。5秒の準備を行うと、新しく開いた最初のプレビューと書き出しは無音ではなくなった。

これは、この保存された状態と環境において、実時間による準備の競合が起きていることを示す。ベンダーの非公開のローダーの実装を特定するものではない。また、5秒で読み込みが完了するという普遍的な上限を証明するものでもない。

遅延して読み込む偽のローダーも、同様の結果だった。準備を無効にすると最初のレンダリングの非無音のアサートが失敗し、準備を有効にすると合格した。この代用品のゲインは、模擬した復元から100 ms の実時間が経過した後にのみ変わる。より多くのブロックを処理しても、速くはならない。

テストでは、予算の不確かさ、準備が未完了であるのに完了とみなさないキャンセル、保持された識別子と繰り返しのサンプル、編集をまたいだ既存のプールの再利用も扱う。

別に確認したところ、VST3 の `reset()` は、毎回、`setActive(false/true)` を含む完全なコンポーネントの再起動を呼んでいた。このライフサイクルは、ベンダーのリソースを解放しうる。現在は、通常のリセットでは `setProcessing` だけをサイクルさせる。保存済みの状態とアクティベーションは維持する。実際の restartComponent の要求は、既存の完全な再起動の経路を使う。ゼロ予算の対照実験は、すでに処理専用のリセットを使っていた。そのため、アクティベーションの変更だけでは、無音は直らなかった。古いアクティベーションのサイクルが、このベンダーの読み込みを独立に再起動していたかどうかは、測定していない。

## 変更と制限

準備は、既存のオフラインのワーカーとプールを使い、リアルタイムのプロセッサとは分離する。新しく作成または復元された、有効な外部のプロセッサには、共有の5秒の予算の間、実時間のペースで無音の入力バスを与える。プロジェクトの MIDI、オートメーション、タイムラインの前進は行わない。子プロセスのメインループは、既存のメッセージポンプを続ける。

制御側は、準備済みの Arc の識別子を保持する。変更のないインスタンスはレンダリングをまたいで再利用し、置き換えられたインスタンスは再度準備する。レンダリングごとのステージングとプロセッサの履歴は、引き続きリセットする。通常のリセットでは、状態の復元は行わない。準備の出力は破棄する。

書き出しのキャンセルは、健全性の待機中、子プロセスの間、10 ms 単位のペーシングの間に確認する。既存の子ごとのプロセスと起動の待機は、進行中の操作に上限を設ける。すでに進行中のベンダーの呼び出しは、即座には中断できない。

バックグラウンドの常駐プールは追加していない。リアルタイム再生と競合する、別の起動、バージョン、キャンセルのライフサイクルを避けるためである。

VST3 と AU には、サンプルの読み込み完了を示す共通の信号がない。そのため、有効な外部のプロセッサは、準備後やウォームの再試行の後でも、`plugin_load_readiness_unverified` の警告を保持する。

- プレビューは `fidelity.warnings` を使う。
- 当時の書き出しは `ExportProgress.warnings` と、既存の `degraded` フラグを使っていた。現在は読み込みの不確かさを `ExportProgress.readiness_notes` に分け、`warnings` と `degraded` は出力の劣化を示す。
- 当時は、すべての UI のロケールで書き出しが警告付きで完了したと表示していた。現在は利用可能な楽器がバイパスされたと誤認させないよう、読み込みの不確かさを成功警告に分類しない。

読み込みに時間がかかる場合は、依然として無音になりうる。警告は、無音の検出や準備完了を主張しない。状態のサイズ、再起動フラグの静止、無音のヒューリスティックは、採用しなかった。アニメーションや、正当に無音のプログラムが、それらを混乱させるためである。

CommandBus、プロジェクトのスキーマ、RPC のメソッド、依存関係、共有メモリのレイアウト、オーディオのコールバックは変えていない。追加した FFI の呼び出しは、float-vst3 の既存の unsafe の境界に収め、SAFETY コメントを付け、SDK の状態、リセット、出力の繰り返しを扱うテストを追加した。

## 使用した楽器と SDK の参照

Windows の MSVC のリリース版を、SDK のブリッジを必須にして使った。起動はツールから継承したコンテキストで行い、`FLOAT_CONFIG_DIR` は分離し、対応するリリース版の sidecar を使った。有効な保存済みプロジェクトとそのカタログは、以前のライブ取得の作業ツリーからコピーした。元のファイルは編集していない。

ベンダーのブラウザ、Native Access、NI の設定、Explorer を親にした置換、GUI は使っていない。Kontakt は Factory Library 2 の Grand Piano で、トラック1本、revision 3、blob `128e3ec08fec889a891b4c37530f03f95039fcb01d2220a74beab3fe48532d59`。

どちらの楽器も、120 BPM で2小節にわたり、MIDI 48／55／60 をベロシティ110で保持する。

- 各表の行は、別々の新しいランタイムを開き、その操作を最初に実行する。その前にプレイバック、プレビュー、書き出しは行わない。
- 48 kHz ステレオ、192000 frames。書き出しは24ビット、アレンジ全体、末尾の余韻は0秒。
- NullBackend は 48 kHz／256 でペースを制御した。物理デバイスやリアルタイムの連続性の認定は主張しない。
- 秒数は、クライアントの処理を含む応答やファイルの完了までの時間を測定している。書き出しの計測には、約0.3秒のイベント購読のセットアップが含まれる。

| 最初の操作 | 秒 | ピーク | RMS | LUFS | dBTP |
| --- | ---: | ---: | ---: | ---: | ---: |
| Massive X のプレビュー（ゼロ予算の対照） | 0.53 | 0.000000 | 0.000000 | undefined | -120.00000 |
| Massive X のプレビュー | 6.49 | 0.401736 | 0.132755 | -16.76973 | -7.91309 |
| Massive X の書き出し | 6.34 | 0.379528 | 0.127379 | -17.26641 | -8.40282 |
| Kontakt のプレビュー | 7.81 | 0.551620 | 0.057987 | -20.33384 | -5.16461 |
| Kontakt の書き出し | 7.69 | 0.551620 | 0.057987 | -20.33385 | -5.16461 |

準備を行った行はすべて、解析した無音の区間がない。Massive X の Animator はベンダーと時刻に依存する。そのため、そのプレビューと書き出し、および別々の新しい実行の結果が、ビット単位で一致するとは主張しない。

SDK の note-expression-synth と AGain は、それぞれゼロ予算の対照と完全に一致した。192000 のステレオ frames（384000 サンプル）で、最大差と RMS の差はどちらも0。`float-audio-lab compare --tolerance 0` の結果は identical true。synth は -12.38852 LUFS、-3.32205 dBTP。AGain は -33.40692 LUFS、-28.30526 dBTP。

## 再現手順と成果物

ignore された成果物はすべて、この作業ツリーの `tmp/offline/` 配下にある。`env.ps1` は、テスト用の SDK と参照バンドルの設定、およびデバッグ版の sidecar を記録する。`verify.py` は、リリース版の sidecar と、別々の設定と実行のディレクトリを使う。起動の出力は常にファイルへリダイレクトする。Discovery のトークンは、ここには再現しない。

```powershell
# Set STEINBERG_VST3_SDK_DIR and the four FLOAT_VST3_*_BUNDLE variables.
# Set FLOAT_REQUIRE_VST3_SDK=1 and own matching FLOAT_PLUGIN_HOST.
floatctl launch --project P --no-audio --http-port 0 > launch.json
floatctl --project P render_preview '{"range":{"start_sample":0,"end_sample":192000}}'
# Separate freshly reopened copy for first export; subscribe to events first.
floatctl --project P export_audio '{"config":{"output_path":"C:\\run\\out.wav","target_hz":48000,"bits_per_sample":24,"range_kind":"all","is_stem":false,"tail_seconds":0}}'
float-audio-lab analyze --wav C:\run\out.wav --report-json analysis.json
floatctl --project P shutdown
```

実行ディレクトリは、`mx-preview-control-zero`、`mx-preview-delivery`、`mx-export-delivery`、`kontakt-preview-delivery`、`kontakt-export-delivery`、`sdk-{synth,again}-preview-{control-zero,delivery}`。それぞれに、状態、数値の要約、生のプレビューや音声、または WAV を含む。該当する場合は、書き出しの進捗イベントも含む。測定値は `numeric-results.json` と `sdk-{synth,again}-comparison.json` にまとめた。GUI やネイティブのエディタは開いていないため、スクリーンショットはない。

## 検証

最終の直列化したゲートは、4つの SDK バンドル、`FLOAT_REQUIRE_VST3_SDK=1`、およびこの作業ツリーのデバッグ版の sidecar を使って合格した。学習用の依存関係は、この作業ツリーの専用の venv にインストールし、ONNX の fixture のために PATH に通した。

| ゲート | 結果（`tmp/offline/` 配下のログ） |
| --- | --- |
| `cargo fmt --all -- --check` | 合格（`final-fmt.log`） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 合格（`final-clippy.log`） |
| `cargo test --workspace -- --test-threads=1` | doctest を含めて 983 passed、0 failed、8 ignored（`workspace-tests.log`） |
| `cargo test -p float-engine -p float-vst3 -p float-plugin-sandbox -- --test-threads=1` | 合格（`verified-targeted-tests.log`）。後のペーシングの改良も、workspace の全体のゲートに合格 |
| `cargo test -p float-engine --test golden_render_0082 -- --test-threads=1` | 3 passed。WAV は変わらず（`final-golden.log`） |
| `cargo build --release -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins` | 合格。最終の楽器と SDK の行は、このビルドを使った（`delivery-release-build.log`） |
| `apps/desktop` で `npm ci`、`npm run build`、`npm test` | 合格。Vitest 525件、bundle テスト9件（`offline-npm-ci.log`、`final-npm-{build,test}.log`） |

ignore されたハードウェアとパフォーマンスのテストは、成功として数えていない。通常の MSVC のビルドでは、既存のローカライズされたリンカの標準出力の警告が出た。リリース版の `--bins` の結合ビルドでは、Cargo の PDB のファイル名の衝突も報告された。ビルドは完了し、Clippy は警告を禁止した状態で合格した。抑制やしきい値の緩和は導入していない。フロントエンドのビルドは、既存の大きな chunk の警告を残している。

最初の実行で、既存の3つのテストファイルにある、警告の契約の意図的な変更が表面化した。これらの確認は、正確な警告と影響を受けたインスタンスを要求するようになった。一方、音声の一致と健全性の確認は残している。並行するリリース版の LTO の最中に、RT ワーカーのデッドラインのテストが失敗した。直列で再実行すると、元のしきい値で合格した。並行性が原因であることは、独立には切り分けていない。

早い段階の書き出しモニターは、実際のハイフン付きのイベント名ではなく、アンダースコアの名前に一致させていたため、書き出しが完了していてもタイムアウトした。修正後のドライバーで、別のコールドなランタイムを検証した。これらの試行はローカルのログに残しており、合格したゲートとしては数えていない。

## 未検証の範囲

- GitHub の push と、ホストされた GitHub Actions の実行は行っていない。
- macOS と AU、物理デバイス、任意の大きなサンプルライブラリ、長時間の本番運用は未検証。
- 5秒は、不確かさを明示した上での、最低限の安定化の機会であり、準備完了の保証ではない。

## 後片付け

所有するヘッドレスのランタイムは、すべて floatctl で終了した。最終のプロセスの一覧では、この作業ツリーの実行中の実行ファイルはなかった。ウィンドウ、サーバー、兄弟の作業ツリーのプロセスは、開いたり停止したりしていない。リリース版の実行ファイルの SHA-256 は `tmp/offline/delivery-binary-hashes.json` に保持している。
