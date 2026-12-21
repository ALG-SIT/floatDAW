# ADR-0140: プラグイン形式の対応レベルと「実験的」の意味

- 状態: 採用（オーナー決定）
- 日付: 2026-12-21
- 関連: [ADR-0012](0012-isolate-clap-dynamic-loading-unsafe-boundary.md)、[ADR-0014](0014-retained-clap-rt-responsibility-boundary.md)、[ADR-0015](0015-foreign-plugin-sandbox-process-model.md)、Issue #111

## 背景

v0.5.1では、LinuxでVST3とCLAP、macOSとWindowsでCLAPを扱えるようにする。これらの組み合わせは、既存のmacOS・WindowsのVST3やmacOSのAUほど多くのプラグインと機械で確かめられていない。確かめた範囲の違いを利用者とAIパートナーに示す一方で、検証が少ない形式だけ機能を削ると、同じプロジェクトがOSによって作れたり作れなかったりする。

また、これまでのCLAPカタログは`clap:float.eq`と`clap:float.comp`を返していた。中身は内蔵EQとコンプレッサーの名前だけで、エンジンはこのIDを処理しないため、チェーンに入れると音が素通りしていた。

## 決定

形式とOSの組み合わせごとに対応レベルを1つ決める。レベルは`stable`、`experimental`、`unsupported`の3つとする。

| 形式 | macOS | Windows | Linux |
| --- | --- | --- | --- |
| 内蔵 | stable | stable | stable |
| VST3 | stable | stable | experimental |
| CLAP | experimental | experimental | experimental |
| AU | stable | unsupported | unsupported |

`experimental`は確信度の表示であり、機能の縮小ではない。専用画面、パラメータ、保存、Undo、AIパートナーからの操作、オフライン書き出しを、`stable`と同じように提供する。違いは、確認したプラグインと機械が少ないことと、既知の問題を文書に載せることだけである。

対応レベルは`float_plugin::BackendKind::support_level_on`だけが決める。プラグインカタログの各項目は実行中のOSのレベルを`support`として持つ。キャッシュから読んだカタログでも読み込み時に計算し直すため、別のビルドで書いた値は残らない。UIは形式の見出しと各プラグインの状態に「実験的」と表示する。AIパートナーのカタログ応答にも同じ`support`を含める。

旧カタログの`clap:float.eq`と`clap:float.comp`は廃止する。プロジェクトの読み込み時に、チェーンとオートメーションの対象にあるこの2つのIDを`builtin:float.eq`と`builtin:float.comp`に書き換える。パラメータ名は内蔵版と同じなので、値とオートメーションはそのまま引き継がれる。文書の構造は変わらず、書き換えた結果は以前の版のアプリでも内蔵プラグインとして読めるため、`schema_version`は上げない。旧版が書いたカタログのキャッシュにこの2つが残っていても、読み込み時に取り除く。

`float-self-clap`が作る`FloatDSP.clap`（`dev.floatdaw.self-eq`、`dev.floatdaw.self-comp`）は、CLAPホスト経路の試験用プラグインとして残す。カタログには載せず、テストとCIで外部CLAPの読み込みを確かめるために使う。書き換えの対象にも含めない。

## Linux VST3 の検証範囲（#126）

SDK 付きのスキャナと音声処理の子プロセスは同じ規則でバンドル内の共有ライブラリを選ぶ。[Linux 展開版の検証手順](../linux_portable.md)では SDK 付属の ADelay を使う。単一のエフェクトでの確認であり、専用画面（#129）や他製品の互換性を保証するものではない。対応レベルは `experimental` のままとする。

## 影響

- 旧プロジェクトで素通りしていたEQとコンプレッサーが、読み込み後は実際に効くようになる。音が変わるのは意図した修正である。
- 外部CLAPのスキャンは[ADR-0142](0142-external-clap-discovery.md)で実装した。検出した外部CLAPは、エンジンが処理できるようになるまで`available: false`で表示し、チェーンへの挿入を拒否する。`FloatDSP.clap`のIDと旧`float.eq`・`float.comp`はカタログに載せない。
- 対応レベルを変えるときは、この表と`support_level_on`のテストを同じ変更で更新する。
