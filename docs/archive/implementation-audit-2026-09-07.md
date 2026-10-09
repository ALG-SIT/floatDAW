# 2026年9月7日の実装監査

更新日: 2026-09-07
監査記録: `docs/reports/0088_project_implementation_audit_20260907.md`
対応記録: `docs/reports/0088_remediation_20260907.md`

この監査は2026年9月7日時点の実装を対象とする。現在の構成は[システム概要](../design/system-overview.md)を参照する。

## 状態の定義

| 状態 | 定義 |
| --- | --- |
| 実装済み | 製品コードが存在する。検証済みであることは示さない。 |
| 自動検証済み | 決定的な単体・統合・Agent受け入れテストが対象の振る舞いを検証する。 |
| 実機検証済み | OS・機器・プラグインを指定した組み合わせで動作を確認した。 |
| モデル品質検証済み | 固定コーパスで基準値を上回り、品質・実行時間・ライセンスの条件を満たした。 |
| リリース可能 | 自動・実機・セキュリティ・移行・文書・サポートの各ゲートを通過した。 |

過去の報告書にある「Phase完了」は、その報告書が定めたソフトウェア範囲の完了を示す。リリース準備率には換算しない。

## 機能ごとの監査結果

| 機能 | 2026年9月7日時点の状態 | 主な根拠 | 残るリリース条件 |
| --- | --- | --- | --- |
| CommandBus、全件適用のBatch、提案、Undo | 自動検証済み | `crates/float-core/tests`、`crates/float-engine/tests/engine_service_flow.rs` | CI全体と移行の組み合わせ試験 |
| 保存・読込・自動保存・復旧・GC、プラグイン状態の保持 | 自動検証済み | `phase1_persistence.rs`、`engine_service_flow.rs`、sandbox状態の往復試験 | 実機でのクラッシュ・電源断、商用プラグインの試験 |
| 再生、ループ、オートメーション、拍子マップ、MIDI表現 | 自動検証済み | engine統合テスト、desktop Vitest | 実機と機器の組み合わせ試験 |
| 録音（単一テイク） | 自動検証済み | `recording_0054.rs`、Agent録音経路 | 実機の音声・MIDI入力試験 |
| ループ録音、パンチ、テイク、コンピング | 未実装 | — | 録音→ループ→テイク→コンプ→Undo→再読込の受け入れ試験 |
| Bus sendとPDC | 自動検証済み | 再生・プラグイン統合テスト | 外部サイドチェーン入力は未対応 |
| Folder・Group・VCA | 未実装 | — | 独立した階層構造とVCA用Command |
| 外部サイドチェーン端子 | 未実装 | — | 循環検査、PDC、kick→compressorのゴールデン音声fixture |
| WAV/AIFF/FLAC/MP3/AAC/ALACの読み込み | 実装済み | Symphoniaのデコードからプロジェクト周波数のproxy生成まで | codec fixtureの組み合わせ試験、特許・ライセンス確認 |
| ローカル・クラウドAI provider | 境界を自動検証済み | `ai_provider_tests.rs`、automation RPC | providerの利用可否とクラウド送信への同意は実行時条件 |
| 音声ML機能 | 実装済み | training/ONNX smoke、worker不在時の縮退試験 | 下記のモデル品質条件 |
| CLAP/VST3/AU hosting | 状態保存と縮退を自動検証済み | opaque stateの保存・再読込試験、plugin degrade matrix | 下記の実機プラグイン対応試験 |

<a id="model-quality-gates"></a>
## モデル品質の条件

以下は2026年9月7日の監査で定めた評価基準であり、現在の合否を示すものではない。配布する各モデルには、コーパスのhash、プロジェクト単位の訓練・検証分割、ライセンス、再配布の許可、圧縮後の容量、最大RSS、p50/p95遅延を記録する。worker不在時やモデルを拒否した場合は、代替処理であることを明示する。

| 機能 | 品質基準 | 実行時基準 |
| --- | --- | --- |
| Audio embedding search | recall@10 ≥ 0.80 and ≥ +0.10 over metadata-only baseline on a frozen, rights-cleared corpus | p95 ≤ 100 ms/query, peak RSS ≤ 512 MiB |
| Two-stem separation | median SI-SDR improvement ≥ 6 dB; no evaluated class below 3 dB | ≥ 1× realtime on supported CPU, peak RSS ≤ 1 GiB |
| Audio-to-MIDI | onset-tolerant note F1 ≥ 0.80 and beat/downbeat F1 ≥ 0.85 | p95 ≤ 0.5× clip duration, peak RSS ≤ 1 GiB |
| Audio-to-parameter | grouped-project holdout MAE beats train-mean baseline by ≥ 15%; non-zero target contract mandatory | p95 ≤ 100 ms, peak RSS ≤ 512 MiB |

各機能は日付付きの根拠レポートがそろうまで、UIで実験段階と表示し、DSPまたは手動による代替手段を示す。

## 実機プラグイン対応の条件

対応を表明するには、プラグイン名とバージョン、OSバージョン、アーキテクチャ、サンプルレート、バッファサイズごとに、日付付きの結果を残す。試験では、スキャン、起動、エディタの開閉、パラメータのオートメーション、プロセス内での不透明状態の保存と別プロセスでの再読込、意図的なクラッシュ、縮退状態での再起動、レイテンシ変更、PDC音声比較を確認する。結果がない組み合わせは「未確認」とし、「対応済み」と扱わない。SDK不在時の縮退試験は、別の自動検証条件として扱う。

## 未実装のDAW機能

ループ録音のテイク管理とコンピング、Folder・Group・VCA、外部サイドチェーンは、ループ再生、Busトラック、コンプレッサーから対応済みと推定しない。受け入れ手順は上表に示した。各機能はCore CommandとCommandBusを通して実装し、UIまたはengineだけで状態を持つ形は部分実装として認めない。

## 次の機能追加に向けた保守性の条件

`App.tsx`、`PianoRoll.tsx`、`Timeline.tsx`、desktop facade、Tool APIは、複数の責務を抱える大きな実装単位だった。行数だけをリリース上の欠陥とはみなさないが、横断的な機能を追加するときに、これらの中核へ独立した非同期処理のライフサイクルを増やさない。振る舞いを保つテストを各境界に用意し、波形要求とcache、AI要求・キャンセル・再同期、録音と保留中テイクの状態機械、設定の適用とロールバック、表示専用の構成の順に責務を切り出す。実行可能な境界を設けない一括書き換えはF44の実装として扱わない。
