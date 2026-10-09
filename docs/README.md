# Float DAWのドキュメント

Float DAWを利用・開発する人向けに、目的に応じた文書を案内する。

## 利用と開発

| 読みたい内容 | 文書 |
| --- | --- |
| プロジェクトの紹介 | [README](../README.md) |
| 現在の構成と編集モデル | [システムの構成](design/system-overview.md) |
| 機能と実装の所在 | [機能と設計の一覧](current_implementation_status.md) |
| 開発環境、起動、配布、テスト | [開発ガイド](development.md)、[Windowsビルド](windows_build.md) |
| インストール済みアプリから操作する | [同梱操作ガイド](installed_agent_guide.md) |
| AIと共通制作APIを使う | [共通制作Agentガイド](ai/shared_production_guide.md) |
| UIと音声を無人で検証する | [エージェント検証ガイド](ai/agent_verification_guide.md) |
| コントリビューションと品質ゲート | [共同開発ルール](../AGENTS.md) |

## 設計と検証

基本設計は[アーキテクチャ設計書](float_daw_architecture_v3.md)、[補遺](float_daw_architecture_v3_1_addendum.md)、[実装前の修正](float_daw_v3_2_pre_implementation_fixes.md)、[最終パッチ](float_daw_v3_3_final_patch.md)の順に読む。後の文書が変更した設計を優先する。保存形式と制作APIの更新は[ADR-0107](adr/0107-single-file-project-container.md)、[ADR-0108](adr/0108-single-file-project-on-every-os.md)、[ADR-0109](adr/0109-shared-production-skills-api.md)を参照する。

| 分類 | 内容 |
| --- | --- |
| [ADR](adr/README.md) | 採用・却下した方式と理由、変更の影響 |
| [設計資料](design/README.md) | 時間、音声、UI、検証基盤の契約 |
| [UI設計](ui-ux/README.md) | 画面構造、操作、フォーカスと動き |
| [タスクと受け入れ条件](tasks/README.md) | 機能の要求と機械判定できる条件 |
| [検証レポート](reports/README.md) | 不具合、再現条件、測定値、回帰テスト |
| [旧設計と過去の計画](archive/README.md) | 以前の設計、段階別の計画、日付付きの実装監査 |
| [RTメモリの代替設計](rt-memory-fallback.md) | グラフ回収方式を再評価する条件と比較案 |
| [トラック処理の並列化](phase2_static_track_parallelism_design.md) | 処理を並列化する判断とリアルタイムの制約 |
| [CIの運用](ci_cost_policy.md) | 差分判定、キャッシュ、実行上限 |

## 文書の保存先

リポジトリには、製品の紹介、利用・開発手順、設計判断、仕様、再現と検証に必要な資料を置く。同梱デモの仕様、生成条件、回帰テストも開発資料として扱う。

参考曲の調査、試聴メモ、作曲・編曲の意図、個別楽曲の音色・ミックス・納品記録は、Personal Knowledge Baseの`02_Areas/music-production/`で管理する。制作中に見つかった不具合は、曲の制作記録から分け、リポジトリだけで再現条件を読める開発レポートにする。

一時的な担当者指示、未コミット差分を前提にした引き継ぎ、ローカル生成物を継続文書にしない。コードから復元できない長期的な目的や判断はKnowledge Baseへ、製品を変更するための仕様と根拠はリポジトリへ保存する。

## 同梱素材と訓練

- [訓練とONNX出力](../training/README.md)
- [ドラム素材の出典](../apps/desktop/src-tauri/factory/drums/PROVENANCE.md)
- [サンプラー音源の出典と補正](../apps/desktop/src-tauri/factory/instruments/PROVENANCE.md)
- [アプリアイコンの素材と更新](../apps/desktop/src-tauri/icons/icon-composer/floating-tracks/README.md)
- [同梱する制作Skills](../crates/float-tools/skills/production/SKILL.md)

第三者のライセンス本文と帰属表示は原文を保持する。
