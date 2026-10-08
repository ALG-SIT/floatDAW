# Partnerの単一チャット画面の検証（2026-10-08）

## 振る舞い

作曲・編曲・音色・評価・Mixの依頼を同じチャットから送信する。
Partner内の会話/提案/制作タブを廃止し、会話、提案の部分選択・preview・採用・Undo、
制作sessionの計画/記録、work branchの部分採用を一つのスクロール領域で扱う。
入力欄は領域の外側の固定footer行に置き、長い会話や制作記録をスクロールしても残る。
Skills本文は制作欄で初期折りたたみにする。

provider未設定でも制作と候補操作へ到達でき、LLMへの送信は設定まで無効にする。
AI実行後はcore revision不変でも制作記録を再取得し、生成されたproduction sessionへの移動は一度だけ行い、その後の通常応答・失敗・キャンセルおよびHistory等との画面往復では手動選択を維持する。初期読み込み中の新規session生成も更新を落とさず反映し、古い更新応答は破棄する。
履歴等の外側context panelへ移動して戻った際は、チャットのスクロール位置と提案/制作の展開を保持する。

## 実バックエンドとReact UI

macOS debug、48 kHz、headless NullBackend、隔離projectを使用。
`floatctl launch --project P --new-project --no-audio --http-port 0`で起動し、
共通Agent APIで制作sessionと独立したLead/Bass候補のwork branchを作成した。
`npm run floatui -- --project P --port 1456 open`で実バックエンドへ接続し、
Partner→同画面の「制作」→Leadのみ選択→採用を実施した。

- PASS: `floatui snapshot`と`floatctl query_state`はともにrevision 1、Lead choiceの1 track。
  Bass choiceは本体へ追加されなかった。
- PASS: History→Partnerの画面移動後も制作欄が展開されたままで、入力欄が同画面のfooterにある。
- UI errorsは0。機械記録は`tmp/shared-production/unified-ui/acceptance-report.json`。
- 画像は`tmp/shared-production/unified-ui/selected.png`、`adopted.png`、`unified-chat-final.png`。
  画像を実際に確認した。今回追加した音楽品質の証明ではなく、操作と状態投影の検証である。
- 所有していたブラウザ/Viteとheadless runtimeは終了した。生成物・discovery credentialはコミットしない。

## 自動チェック

- `npm run build`: PASS。
- `npm test`: 69 files / 646 tests、Node sidecar tests 11件PASS。
- `FLOAT_UI_TEST_PORT=1455 npx playwright test --reporter=line`: Chromium 65/65 PASS（32.2秒）。
- ProductionPanelの追加回帰: core revision不変でも実行に紐づく制作sessionを表示。生成A→手動B→通常refreshでB維持→新規Cへ移動、初期一覧の遅延中にCが生成される場合、Cの取得待ち中にBを手動選択した場合、画面往復後のB保持も確認。
- ブラウザの追加/更新回帰: provider未設定時の制作/候補アクセス、部分選択、Skills本文の折りたたみ、
  長文と再試行、待機中のHistory→PartnerでscrollTop=50保持、入力欄の画面内配置。

初回のブラウザ確認で、制作内容を下へスクロールするとsticky入力欄が画面外へ消える不具合を検出した。
入力欄をスクロール領域の外へ移し、回帰検証した。旧タブを前提としたテストを新しい同画面操作へ更新し、
fixtureの共通Agent APIに型に沿う空結果を追加した。assertionを無効化して通す修正は行っていない。

Rust/Command/schema/権限の変更はない。基盤と実LLMの編集→測定は
[共通制作基盤の検証](shared-production-skills-2026-10-08.md)を参照する。
Chromiumでの確認であり、WKWebView固有動作は今回未実行。
