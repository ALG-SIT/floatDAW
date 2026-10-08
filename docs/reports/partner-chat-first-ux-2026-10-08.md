# Partnerのチャット一本化と分析タブ・全体UXの改善（2026-10-08）

## 背景

Partnerパネルは提案/制作セクションを常時表示しており、チャット領域を圧迫していた。
制作セクションは目標・制約・計画・記録の入力フォーム、Skills本文、revision番号、
作業ブランチ作成ボタンなど内部の作業単位をそのまま露出していた。
分析タブはタブ移動で結果が消え、数値の羅列だった。

## 変更

- Partnerは一つのチャットだけで完結する。提案（Draft）は生成した発話の中にカードとして表示し、
  起点の発話がない提案（外部MCPなど）のみ会話末尾に「連携ツールからの提案」として並べる。
  カードは採用/却下/A-B試聴だけを常時表示し、計画の部分選択・強さ・再調整・解析表は「詳細と調整」に畳む。
  セッションID、snapshot revision、action_id、semantic spacing、生のfidelity statusは表示しない。
- 制作session UI（`ProductionPanel`）を削除し、発話単位の`PartnerWorkCandidates`に置き換えた。
  AIがリクエストから組み立てた目標・条件・進め方を読み取り専用で示し、work branchの候補を
  依存関係込みで選択→結果確認→反映できる。入力フォーム・Skills閲覧・手動ブランチ作成は無い。
- Partner agentの指示に、ユーザーの自然言語から目標・制約・計画を導出して
  `update_production_session`で保存すること、ユーザーにフォーム入力や再記述を求めないことを追加した。
- ルーティング詳細と生成ステージは用語設定が「technical」のときのみ表示する。
- 空の会話には依頼例を表示し、クリックで入力欄に入る。provider未設定時は案内のみ表示する。
- `.partner-panel`の`height: calc(100vh - 154px)`を廃止しpaneを埋めるflexにした。
  浮動pane内のタブヘッダーの負マージンが閉じるボタンのフォーカスリングを切っていたのを修正した。
- 分析タブ: 結果・範囲・実行中リクエスト・ピークホールドをモジュールstore（`analysisStore.ts`）に置き、
  タブ移動後も保持する。概要チップ、LUFSゲージと配信ターゲット、トゥルーピーク、帯域バー、
  ステレオ相関メーター、クリップ位置のタイムライン、トラック別ピークバーで視覚化した。
- 全体監査による修正: Historyの内部ID/revision/操作種別をtooltipへ移し誰がいつ行ったかを表示、
  clipをUUIDではなく「N小節目のクリップ」と表示、録音中ステータスを経過時間と音名で表示、
  ミキサーのトラック種別を翻訳しリネームをキーボード（Enter/F2）で可能に、トップバーのアイコンボタンの
  aria-label統一、ブラウザpaneのinline styleをテーマ対応クラス化（取り込みボタンを警告色から主色へ）、
  context tabを11pxへ、センドのPRE/POST/On/Offを翻訳しOnトグルに`aria-pressed`、
  AI provider切替時に以前のendpoint/modelをモーダル内で保持。
- 新規文言は16言語すべてに追加した。

Command、schema、権限、CommandBusの変更はない。

## 検証

- `npm run build`（`tsc -b`含む）: PASS。
- `npm test`（vitest）: 69 files / 651 tests PASS。
- Playwright（Chromium）: 全66件PASS。Partnerの単一チャット（提案カードの詳細内での計画部分選択、
  発話内の制作候補の依存込み採用、History往復後の保持、通常回答に候補カードが出ないこと、依頼例）、
  分析タブの視覚表示・横スクロールなし・タブ往復で再解析せず保持することを追加検証した。
  録音ステータスの期待値をsample数から経過時間表示へ更新した。
- `cargo fmt -p float-desktop -- --check`、`cargo clippy -p float-desktop --all-targets -- -D warnings`、
  `cargo test -p float-desktop --lib partner_agent`（18 passed）: PASS。
- スクリーンショットで、Partner発話内の目標/条件/計画と候補カード、畳まれた提案カードの詳細、
  分析タブの概要チップとゲージを確認した。Linux Chromiumでの確認でありWKWebView/実LLMは未実行。
