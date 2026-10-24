# ADR-0099: Factory demoをCommand マニフェストと同梱stemで構成する

- Status: Accepted
- Date: 2026-10-03
- Amended by: [ADR-0114](0114-native-audio-export-encoders.md)（新しいステムの形式）
- Supersedes: `crates/float-tools/src/templates.rs`で生成していたPrism Afterglow、Paper Constellations、Tidal Circuit

## 背景

プロジェクトホームにある3曲は、テンプレートの作成時にRustコードから生成していた。曲全体を制作する場合、音符、パラメーター、オートメーションをソースコードに記述する方式は拡張しにくく、生成器の表現力にも限界がある。KontaktやVitalなど外部の楽器を使った曲は、それらを導入していない環境でも開けるデモとして配布できなかった。新しいデモは5曲とし、2曲はFloatの内蔵機能だけを使う。残る3曲には外部音源のステムを同梱し、内蔵プラグインでミックスとマスタリングを行う。そのうち1曲はステムに加えてFloatの楽器でリアルタイムにMIDIを演奏する。

## 決定

Factory demoは`factory/demos/<id>/`に置く。`demo.json` format 1は`sample_rate`、`media`一覧、通常のCommand JSON（Tool API/automation RPCと同じ`{kind, payload}`形式）による順序付き`batches`を持つ。`stems/*.m4a`は`media[].file`から参照するAAC stemである。内蔵のみの曲は`media[].factory`から`instruments/*.flac`または`drums/*.flac`のstarter サンプルを参照でき、音声を重複同梱しない。

`float_tools::demos::build_demo`は新規プロジェクトへ全mediaをimportし、各Batchを`ExecuteSafe`で`CommandBus::apply_batch`する。demoも通常編集と同じ検証、diff、記録を通り、別プロジェクト formatを増やさない。マニフェスト内のUUIDはすべて新規値へ置換する。`<instance>:<param>`や`track:<id>:fader`など複合automation targetも含む。同じdemoから作ったプロジェクト間で識別情報を共有しない。media パスは相対パスで`..`を含まず、demo ディレクトリまたはfactory ディレクトリ内に解決する。

Factory manifestは保存済みのProject初期状態を組み立てる入力である。編集可能なtrack fader範囲より高い既存値は、通常CommandBusでは上限値で構築し、返却するProjectの保存状態に元の有限値を復元する。この互換処理は同梱factory manifestの読み込みだけに置き、一般のCommandBus、Production API、ユーザー編集には例外を設けない。

`factory/`はTauriのバンドルリソースとする。`float_tools::factory_dir`は`FLOAT_FACTORY_DIR`、実行ファイルに付属するリソース（macOSバンドル、Windows/Linuxのパッケージ配置）、開発・テスト用のソースツリーの順に探索し、ヘッドレスとデスクトップで同じファイルを使う。

マニフェストは完成したFloat プロジェクトからdemo export toolで生成する（`project.json`からCommand群へ変換）。factory テストは全demoを構築し、内蔵プラグインのみの利用と、指定sectionがfinite・unclipped・無音でないことを確認する。

## 理由と影響

Float上でdemoを制作・更新でき、Rust generatorを編集しなくてよい。削除はdemo ディレクトリとfactory entryを取り除く。stem曲あたり約45 MBのAACをrepositoryとbundleへ含める（AAC 256 kbpsをGit LFSなしで直接コミットする方針）。作成プロジェクトへproxyをdecodeする。Symphonia 0.6はMP4 edit listをparseしても適用しなかったため、encoder priming（FFmpegで1024 frame）によってAAC importが遅れる問題を修正し、containerがdelayを報告しない場合はsound トラックの`elst`からpriming/paddingをtrimする。

[ADR-0114](0114-native-audio-export-encoders.md)でAACの書き出しを廃止したため、新しく作るデモと作り直すデモのステムはMP3（CBR 320 kbps）にする。MP3の先頭にはLAMEタグがあり、Symphoniaがエンコーダーの遅れと終端の詰め物を取り除く。既存のAACステムはそのまま同梱し、上記のedit list処理で読み込む。

新しいappが書いたマニフェストを古いappが読めない場合がある。`format`でversion管理し、CommandBusで検証する。CIのfactory テストで互換性を検出する。

## 検証

全demoの構築、内蔵プラグイン限定、marked sectionのfinite/unclipped/non-silent条件をfactory テストで確認する。AAC edit-list処理とpriming/paddingの回帰はmedia テストで検証する。
