# 共通Production Skills/APIの開発検証（2026-10-08）

## 対象と設計

内部Partner、GUI制作パネル、外部MCP/bridge/automationが同じSkill registryとAgent APIを使用する。
設計と操作契約は[ADR-0109](../adr/0109-shared-production-skills-api.md)と
[共通制作Agentガイド](../ai/shared_production_guide.md)を参照する。
これは開発用の隔離プロジェクト・合成音による検証記録であり、個別楽曲の制作記録ではない。

- Skillsは7文書を安定ID/version/hash付きで同梱し、必要なschemaを段階的に取得する。
- CommandBusによるrevision検査・atomic commit・Undoを維持する。ReadOnlyの採用拒否、
  別runtimeでの承認receipt利用拒否、commit後の保存失敗の構造化通知を回帰検証する。
- 制作sessionは目標・制約・計画・判断・測定JSONを保存する。work branchは目的単位・依存閉包で選択mergeする。
  部分merge後の残り候補は自動rebaseせず、最新本体から再構成する。
- 主信号、solo track、clipを分けた実レンダー分析と、capture/export WAVの数値解析を共通APIで提供する。
- MCP stdioは共有desktop runtimeを起動/接続する。所有childは通常終了だけでなく起動途中のエラーでも回収する。

## 実runtimeによる受け入れ

macOS、debug build、48 kHz、headlessのnull audio backendを使用した。
次の操作はいずれも実backendで実施し、mock応答ではない。

```sh
cargo build -p float-desktop -p float-tools --bins
python3 scripts/shared_production_accept.py --work tmp/shared-production/final-runtime-accept --keep
scripts/agent_accept.sh --work "$PWD/tmp/shared-production/standard-final"
scripts/plugin_degrade_matrix.sh --work "$PWD/tmp/shared-production/degrade-final" --keep
scripts/ui_layout_check.sh --work "$PWD/tmp/shared-production/layout-final" --keep
```

- 共通catalogは89 operations。runtime state・recording inputs・master meter/spectrum・factory catalogのheadless取得もPASS。
- 共有API受け入れ: PASS。インポート後revision 1、project mix 48,000 frames、fidelity full。
  true peak -9.111153 dBTP、5帯域のエネルギー合算によるRMS推定 -12.129215 dBFS。
  同じAPIから元WAVの指定範囲解析も成功した。
- 部分merge: 独立した候補2件から1件だけ選択しrevision 1→2、元トラックと選択候補だけの2 tracksとなった。
  exact receiptによるUndoでrevision 2→3、元の1 trackへ戻った。再起動後session IDも復元した。
- 標準agent受け入れ: PASS。RT出力tapのcaptureはpeak 0.5、57,344 frames、discontinuities 0。
- plugin degrade matrix: 全組み合わせPASS。外部pluginがない条件を能力・fidelityとして扱う。
- UI layout gate: PASS、描画範囲違反0。
- Browser全体検証でexportのCancel出現時にStartボタンが1px伸長する既存不具合を検出した。
  アクションボタンの高さを固定し、既存exact position assertionを維持して修正した。

共有受け入れはCIのagent-acceptanceにも追加し、数値JSONをartifactへ保存する。

## 実GUIによる部分採用

`npm run floatui -- --project ../../tmp/shared-production/ui/project --port 1439 open`で、
実headless backendに接続したReact UIをChromiumから操作した。
制作タブでsession、Skills本文、目的別branchを確認し、Lead/Bass候補からLeadだけを採用した。
`floatui snapshot`と`floatctl query_state`の両方がrevision 1、Lead candidate 1 trackとなり、Bassは追加されなかった。
スクロールを修正して下部の選択・render・採用ボタンへ到達できることも確認した。
外部Agentのsession/branch更新は「更新」ボタンで再取得できる。

ローカル画像は`tmp/shared-production/ui/partial-selection.png`と`partial-adopted.png`。
生成物をリポジトリへコミットしない。これはChromiumでの確認であり、WKWebView固有動作の検証ではない。
並列ビルド中のGUI null backendではxrun通知があったため、当該GUI操作を実機RT性能の証明には用いない。

## 実LLMのPartner実行

LM Studioの`qwen/qwen3.8-27b`をlocalhostで利用し、合成440 Hz音源をインポートした隔離プロジェクトに対して
「既存トラックのゲインを2 dB下げて本体に反映し、その後2秒を数値解析する。追加・削除はしない」と日本語で依頼した。

- 最終版: PASS、112.72秒（実装snapshot `875ef2b`）。revision 1→2、gain 0.0→-2.0 dB、トラック追加/削除なし。
- 共通APIでoverview取得、Command schema取得、提案、実行、変更後分析を実行した。
  completion checkで測定revision 2と現在revision 2の一致を確認した。
- 変更後project mix、revision 2、0–96,000 samples、48 kHz、fidelity full。
  integrated loudness -14.72 LUFS、true peak -14.03 dBTP、centroid 460.06 Hz、crest factor 3.01 dB。
  clip/無音検出なし。測定JSONをsession recordに保存した。
- 最終報告は日本語（途中の進捗文には英語も含む）、draft_idなし、proposal_status=not_requested、validation_errorsなし。
  実行済みの古いdraftに対する採用ボタンは出さない。
- 途中の検証ではQwen3.6のprovider tool parse失敗と、Qwen3.8の巨大schema/strict JSON textによる未実行があった。
  必要なschema定義だけを返すよう縮小し、登録methodと厳密なstep schemaを検証したtext応答にも対応した。
  改善後の複数実行でedit→測定が成功したが、モデル全般や全制作タスクの成功率を保証する結果ではない。

カタログは会話用にmethod/description/必須引数/Command語彙を要約し、完全な結果はartifactへ保存する。
必要schemaは段階取得し、測定JSONを省略しない。最新実行のcontextは53,724 bytes。
直前版の実行は103,127 bytesだったが、モデルの呼出し経路も異なるため性能の統制比較ではない。

ローカル機械記録は`tmp/shared-production/live6/report.json`。モデルの説明文中の比較・音楽的推測を、
測定していないbefore条件や聴感の検証済み事実に昇格させない。

## 自動チェックと未確認範囲

- `cargo fmt --all -- --check`: PASS。
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS。
- `cargo test --workspace`: PASS（1,150 passed / 14 ignored、111 suites）。childの早期エラー回収も追加テストでPASS。
- `npm run build`、`npm test`: PASS。Vitestは69 files / 641 tests、sidecar Node tests 11件。
- `training_venv/bin/python -m pytest training`: 11 passed / 1 skipped。
- `npm run test:ui`: Chromium 64 tests PASS。再試行後も初期会話を含むcontext上限を検査する回帰テストも追加した。
- 追加runtime回帰: headless MIDI注入からAI actor/sourceの1 clip commit、factory drum kitのfinite/non-silent音声・変更前との差・Undo後の完全復元、stale revisionでbuffer/peaks/render維持を確認。GUI MIDIのsourceも維持する。
- 保存回帰: 共通saveがGUIと同じ.floatproj packを使用し、core revision不変のsession-only変更を別work_rootへreopenして確認。制作記録だけの変更で両backend dirty表示が変わり、保存後cleanになる。制作UIも同一revisionの表示を再取得する。
- 録音競合: 古いrecording session IDで別の新規録音を停止できず、正しいIDのみtakeをcommitしてIDを解除する。Partnerも取得したIDへ停止を束縛し、外部停止・置換を自分のcommitと扱わない。
- session並行更新の再試行は`ToolErrorCode::StaleDraft`で判定する。文言が変わった競合を受け入れ、同じ文言を含むValidationを拒否する回帰もPASS。
- Partner追加回帰: 17 passed / 1 ignored。録音中done拒否、実行終了時の録音確定、音色変更後の測定無効化、現在revisionのfull-mix解析確認、provider失敗時の試奏note-offを検証。
- ReadOnlyでsample/factory/録音等をadapter dispatch前に拒否、MCP bridge importのactor/sourceが実callerに一致することも確認。
- 追加契約: ReadOnly採用拒否、revision競合、cross-runtime/one-shot receipt、partial branch、
  post-commit保存失敗通知、track/clip isolation、PCM除外、schema参照閉包、GUI/headless catalog parityを検証。

Jevのcloud routingは既存consent下の任意機能で、今回実サービスとの通信は未検証。
Windowsはfloatctl/automation経路を実装するが、このMacからのWindows実runtime操作は未検証。
WKWebView、外部plugin全製品、実オーディオ機器、全曲の聴感・音楽的品質もこの受け入れ範囲外である。
1回のPartner実行は最大24 steps / context 120 KB、branchは累積64 Commands、WAV解析は最大60秒/16M samples。
長い制作は保存sessionと段階的な操作で継続する。専用のsession再開UIや自動branch rebaseは未実装である。
