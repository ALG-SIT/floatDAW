# 機能と設計の一覧

Float DAWの実装を調べる開発者向けに、機能、コード、設計判断、操作方法を対応づける。利用可能な操作は、起動したアプリの`get_capabilities`と`get_agent_tools`で取得する。

## 編集と保存

| 機能 | 実装 | 設計・操作方法 |
| --- | --- | --- |
| 編集、Batch、差分、Undo/Redo | `crates/float-core`、`crates/float-tools` | [基本設計](float_daw_architecture_v3.md)、[共通制作API](ai/shared_production_guide.md) |
| 単一ファイルの保存と旧形式の読み込み | `crates/float-persist`、desktopのboot・保存処理 | [コンテナ形式](adr/0107-single-file-project-container.md)、[全OSの新規作成](adr/0108-single-file-project-on-every-os.md) |
| 制作session、制作ブランチ、変更の選択と採用 | `crates/float-tools/src/agent_api.rs`、制作操作の実装 | [共通制作SkillsとAPI](adr/0109-shared-production-skills-api.md) |
| 録音、ループ再生、MIDI編集、オートメーション | `crates/float-core`、`crates/float-engine`、desktop UI | [録音](adr/0054-midi-input.md)、[時間変換](adr/0041-core-time-projection-contract.md) |
| コードトラック、キー、ノートの和声追従 | `crates/float-core/src/harmony.rs`、`crates/float-persist`、desktop UI（`ChordLane`、ピアノロール） | [コードトラックとキー](adr/0125-chord-track-and-key-signatures.md) |

## 音源と音声評価

| 機能 | 実装 | 設計・検証資料 |
| --- | --- | --- |
| 物理モデル音源・ピアノ `float.piano` | `crates/float-dsp`、`crates/float-plugin`、`crates/float-core` | レジストリから音源とパラメータを公開し、MIDI再生とプラグイン状態の保存・復元に対応。Float Pianoはグランド／アップライト、48鍵同時発音、非線形ハンマー・分散弦・共鳴板・ペダル共鳴を実装。ライブノート判定は試聴スコープの発音とリリースを含む |
| 電気ピアノ `float.epiano` | `crates/float-dsp/src/physical/epiano.rs` | タイン／リードの打撃モードと非線形ピックアップ、32音、ステレオトレモロ、ドライブ |
| 撥弦 `float.pluck` | `crates/float-dsp/src/physical/pluck.rs` | ナイロンギター、スチールギター、エレクトリックベース、ハープ。16音、パームミュートとレベル制御 |
| 弓奏弦 `float.strings` | `crates/float-dsp/src/physical/strings.rs` | バイオリン、ビオラ、チェロ、コントラバス。弓位置で分割した波動ガイドと摩擦接点、胴共鳴、遅延ビブラート、単音レガート、4本のアンサンブル。8音ポリフォニー |
| Float Winds `float.winds` | `crates/float-dsp/src/physical/winds.rs` | フルート・クラリネット・アルトサックスの自励波導路、息圧・レガート・最大4声に対応 |
| Float Brass `float.brass` | `crates/float-dsp/src/physical/brass.rs` | 唇の共振と管の帰還によるトランペット・トロンボーン・ホルン、モノレガートと最大4声に対応 |
| Float Mallets `float.mallets` | `crates/float-dsp/src/physical/mallets.rs` | マリンバ、ビブラフォン、グロッケンシュピール、チューブラーベル、カリンバ。24声の部分音モデル、接触硬度、共鳴管、モーターとペダル制御 |
| 内蔵DSPとサンプラー | `crates/float-dsp`、`crates/float-engine` | [サンプラーのゾーン](adr/0092-builtin-sampler-zone-mapping.md) |
| CLAP、VST3、AUと子ホスト | plugin関連crateとdesktopのAdapter | [プラグインの状態と寿命](adr/0094-plugin-production-lifecycle.md)、[オフライン処理](adr/0103-native-offline-plugin-processing-modes.md) |
| レンダー、解析、比較 | `crates/float-tools`、`crates/float-dsp` | [全曲スペクトル](adr/0100-whole-file-spectrum-analysis.md)、[検証手順](ai/agent_verification_guide.md) |
| ONNX推論、訓練、worker不在時の代替処理 | `apps/ml-worker`、`training`、`crates/float-ml` | [Mix Restoreの契約](adr/0093-mix-restore-contract-v2.md)、[訓練ガイド](../training/README.md) |
| 内部Partner、外部MCP、ヘッドレス操作 | `crates/float-tools`、desktopのAgent Adapter | [認証と承認](adr/0109-shared-production-skills-api.md)、[同梱操作ガイド](installed_agent_guide.md) |

## 制約と評価基準

ループ録音のテイク管理とコンピング、Folder・Group・VCA、外部サイドチェーン入力は、既存のループ再生、Bus、コンプレッサーとは別の機能である。現行のCoreのトラック種別はAudio、Midi、Bus、Masterである。

プラグインの動作確認は、製品名とバージョン、OS、CPU、サンプルレート、バッファサイズをそろえて行う。スキャン、起動、エディタ、状態保存と再起動、クラッシュ時の処理、遅延補正を確認する。SDK不在時の自動テストと、実際のプラグインを使った結果を分けて記録する。

学習モデルの評価では、コーパスのhash、プロジェクト単位のデータ分割、利用・再配布の権利、モデル容量、メモリ、遅延を記録する。品質と実行時間の数値基準は[モデルの評価基準](archive/implementation-audit-2026-09-07.md#model-quality-gates)を参照する。測定値から音楽的な良否や聴取結果を断定しない。

## 検証資料

[検証レポート一覧](reports/README.md)は各試験の条件と結果を記録する。現在の変更の品質ゲートは[開発ガイド](development.md)と[AGENTS.md](../AGENTS.md)に従う。
