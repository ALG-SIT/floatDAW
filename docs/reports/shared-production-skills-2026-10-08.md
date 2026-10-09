# 共通Production Skills/APIの開発検証（検証日 2026-10-08）

## 対象と設計

内部のPartner、GUI制作パネル、外部のMCP/bridge/automationが、同じSkillレジストリとAgent APIを使う。
設計と操作契約は[ADR-0109](../adr/0109-shared-production-skills-api.md)と
[共通制作Agentガイド](../ai/shared_production_guide.md)にまとめている。
これは開発用の隔離プロジェクトと合成音による検証記録であり、個別楽曲の制作記録ではない。

- Skillは7文書を、安定したID・バージョン・ハッシュ付きで同梱する。必要なスキーマは段階的に取得する。
- CommandBusによるrevision検査、一括コミット（atomic commit）、取り消しを維持する。読み取り専用（ReadOnly）の提案の採用拒否、別ランタイムでの承認受領記録の利用拒否、コミット後の保存失敗の構造化通知を回帰テストで検証する。
- 制作セッションは、目標・制約・計画・判断・測定JSONを保存する。作業ブランチは目的単位と依存閉包で選択してマージする。部分マージ後の残りの候補は自動リベースせず、最新の本体から再構成する。
- 主信号、ソロトラック、クリップをそれぞれ分けた実レンダー解析と、キャプチャ・書き出しWAVの数値解析を共通APIで提供する。
- MCP stdioは共有デスクトップランタイムを起動または接続する。自分が起動した子プロセスは、通常終了だけでなく起動途中のエラーでも回収する。

## 実ランタイムでの受け入れ

macOS、デバッグビルド、48 kHz、ヘッドレスのnullオーディオバックエンドで実施した。
次の操作はいずれも実バックエンドで行った。モック応答は使っていない。

```sh
cargo build -p float-desktop -p float-tools --bins
python3 scripts/shared_production_accept.py --work tmp/shared-production/final-runtime-accept --keep
scripts/agent_accept.sh --work "$PWD/tmp/shared-production/standard-final"
scripts/plugin_degrade_matrix.sh --work "$PWD/tmp/shared-production/degrade-final" --keep
scripts/ui_layout_check.sh --work "$PWD/tmp/shared-production/layout-final" --keep
```

- 共通カタログは89 operations。ランタイム状態、録音入力、マスターのメーター/スペクトル、出荷時カタログのヘッドレス取得も合格。
- 共有API受け入れ: 合格。インポート後のrevisionは1、プロジェクトミックスは48,000 frames、fidelityはfull。true peak -9.111153 dBTP、5帯域のエネルギー合算によるRMS推定 -12.129215 dBFS。同じAPIで元WAVの指定範囲を解析できた。
- 部分マージ: 独立した候補2件から1件だけ選び、revisionは1→2になった。元のトラックと選んだ候補だけの2トラックとなった。完全一致の受領記録による取り消しでrevisionは2→3になり、元の1トラックに戻った。再起動後もセッションIDは復元された。
- 標準エージェント受け入れ: 合格。リアルタイム出力のタップ取得は、peak 0.5、57,344 frames、不連続点0。
- プラグイン縮退マトリクス: 全組み合わせで合格。外部プラグインがない条件は、機能範囲とfidelityの低下として扱う。
- UIレイアウト検査: 合格。描画範囲の違反は0件。
- ブラウザ全体の検証で、書き出しのCancel表示時にStartボタンが1px伸びる既存の不具合を検出した。アクションボタンの高さを固定し、既存の位置検証（完全一致のアサーション）を維持したまま修正した。

共有受け入れはCIのagent-acceptanceにも組み込み、数値のJSONを成果物として保存する。

## 実GUIでの部分採用

上記のコマンド`npm run floatui -- --project ../../tmp/shared-production/ui/project --port 1439 open`で、実ヘッドレスバックエンドに接続したReact UIをChromiumから操作した。
制作タブでセッション、Skill本文、目的別ブランチを確認し、Lead/Bass候補のうちLeadだけを採用した。
`floatui snapshot`と`floatctl query_state`の両方で、revisionは1、Lead候補の1トラックとなり、Bassは追加されなかった。
スクロールを修正し、下部の選択・レンダー・採用ボタンに到達できることも確認した。
外部エージェントによるセッション/ブランチの更新は、「更新」ボタンで再取得できる。

スクリーンショットはローカルの`tmp/shared-production/ui/`に保存し、リポジトリにはコミットしない。
これはChromiumでの確認であり、WKWebView固有の動作は検証範囲外である。
並列ビルド中のGUI（nullバックエンド）では、xrun通知（オーディオ処理の遅延による欠落の通知）が出た。そのため、このGUI操作の結果は実機のリアルタイム性能の証明には使わない。

## 実LLMによるPartner実行

LM Studio経由でlocalhost上の `qwen/qwen3.8-27b` を使い、合成440 Hz音源をインポートした隔離プロジェクトに対して、「既存トラックのゲインを2 dB下げて本体に反映し、その後2秒を数値解析する。追加・削除はしない」と日本語で依頼した。

- 最終版: 合格。所要112.72秒（実装スナップショット `875ef2b`）。revision 1→2、gain 0.0→-2.0 dB、トラックの追加・削除なし。
- 共通APIで概要取得、Commandスキーマ取得、提案、実行、変更後の解析を行った。完了確認では、測定時のrevision 2と現在のrevision 2が一致することを確認した。
- 変更後のプロジェクトミックス、revision 2、0–96,000 samples、48 kHz、fidelity full。統合ラウドネス -14.72 LUFS、true peak -14.03 dBTP、スペクトル重心 460.06 Hz、クレストファクター 3.01 dB。クリッピングと無音の検出はなし。測定JSONはセッション記録に保存した。
- 最終報告は日本語。draft_idなし、proposal_status=not_requested、validation_errorsなし。実行済みの古いdraftに対する採用ボタンは表示しない。
- 途中の検証では、Qwen3.6でプロバイダ側のツール呼び出し解析が失敗し、Qwen3.8では巨大なスキーマと厳密なJSONテキストにより実行されない問題があった。必要なスキーマ定義だけを返すよう縮小し、登録済みmethodと厳密なstepスキーマを検証したテキスト応答にも対応した。改善後の複数回の実行で、編集→測定が成功した。ただし、これは特定の条件での結果であり、モデル全般や全制作タスクの成功率を保証するものではない。

会話用のカタログは、method、説明、必須引数、Command語彙を要約する。完全な結果は成果物として保存する。必要なスキーマは段階的に取得し、測定JSONは省略しない。最新実行のコンテキストは53,724 bytes。改善前の実行は103,127 bytesだったが、LLMの呼び出し経路も異なるため、性能の統制比較ではない。

機械記録は`tmp/shared-production/live6/report.json`にある。モデルの説明文に含まれる比較や音楽的な推測は、測定していない改善前条件や、聴感で確認した事実としては扱わない。

## 自動チェック結果と検証範囲外

- `cargo fmt --all -- --check`: 合格。
- `cargo clippy --workspace --all-targets -- -D warnings`: 合格。
- `cargo test --workspace`: 合格（1,150 passed / 14 ignored、111 suites）。子プロセスの早期エラー時の回収も、追加テストで合格。
- `npm run build`、`npm test`: 合格。Vitestは69 files / 641 tests、sidecarのNodeテスト11件。
- `training_venv/bin/python -m pytest training`: 11 passed / 1 skipped。
- `npm run test:ui`: Chromium 64 tests 合格。初期会話を含むコンテキスト上限を、再試行後も検査する回帰テストを追加した。
- 追加のランタイム回帰: ヘッドレスのMIDI注入から、AIアクターとソースによる1クリップのコミットを確認。出荷時ドラムキットの音声が有限値で無音でないこと、変更前との差、取り消し後の完全復元を確認。古いrevisionでも、バッファ、波形ピーク、レンダー結果が維持されることを確認。GUIのMIDIのソースも維持される。
- 保存の回帰: 共通の保存はGUIと同じ.floatprojパッケージを使う。コアのrevisionが変わらないセッションだけの変更を、別の作業ルートで開き直して確認した。制作記録だけの変更では、両バックエンドで未保存表示が変わり、保存後に消える。制作UIも同じrevisionの表示を再取得する。
- 録音競合: 古い録音セッションIDでは、別の新規録音を停止できない。正しいIDのときだけテイクをコミットし、IDを解除する。Partnerも取得したIDに停止を結び付け、外部からの停止や置換を自分のコミットとは扱わない。
- セッションの並行更新の再試行判定は`ToolErrorCode::StaleDraft`で行う。文言が変わった競合は受け入れ、同じ文言を含むValidationは拒否する回帰テストも合格。
- Partner追加の回帰: 17 passed / 1 ignored。録音中のdone拒否、実行終了時の録音確定、音色変更後の測定の無効化、現在のrevisionでのフルミックス解析の確認、プロバイダ失敗時の試奏のnote-offを検証。
- 読み取り専用モードでは、サンプル、出荷時プリセット、録音などを、アダプターへの振り分け前に拒否する。MCPブリッジのインポートで、アクター/ソースが実際の呼び出し元と一致することも確認した。
- 追加の契約: 読み取り専用の採用拒否、revisionの競合、ランタイムをまたぐ/1回限りの受領記録、部分ブランチ、コミット後の保存失敗の通知、トラック/クリップの分離、PCMの除外、スキーマ参照の閉包、GUIとヘッドレスのカタログの一致を検証した。

検証範囲外は次のとおり。
- Jevのクラウドルーティングは、既存の同意のもとで使う任意機能である。今回の範囲には、実サービスとの通信を含まない。
- Windowsでは、floatctlとautomationの経路を実装している。このMacからWindowsの実ランタイムを操作した検証は範囲外。
- WKWebView、外部プラグインの全製品、実オーディオ機器、全曲の聴感・音楽的品質も、この受け入れの範囲外である。
- 1回のPartner実行は最大24 steps、コンテキスト120 KB。ブランチは累積64 Commands。WAV解析は最大60秒、16M samples。
- 長い制作は、保存されたセッションと段階的な操作で継続する。専用のセッション再開UIと自動のブランチリベースは未実装である。
