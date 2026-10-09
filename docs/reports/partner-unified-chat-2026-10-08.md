# Partnerの単一チャット画面の検証（2026-10-08）

## 振る舞い

作曲・編曲・音色・評価・Mixの依頼を、同じチャットから送信する。Partner内の「会話」「提案」「制作」タブは廃止した。会話、提案の部分選択・preview・採用・Undo、制作sessionの計画と記録、work branchの部分採用を、一つのスクロール領域で扱う。

入力欄は、スクロール領域の外側にある固定のfooter行に置く。長い会話や制作記録をスクロールしても、入力欄は残る。Skills本文は、制作欄で初期状態を折りたたみにする。

provider未設定でも、制作と候補の操作に到達できる。LLMへの送信は、設定が済むまで無効にする。

AI実行後は、core revisionが変わらなくても、制作記録を再取得する。生成されたproduction sessionへの移動は一度だけ行う。その後の通常応答・失敗・キャンセル、およびHistoryなどの画面往復では、手動の選択を維持する。初期読み込み中に新規sessionが生成された場合も、更新を落とさず反映する。古い更新応答は破棄する。

履歴などの外側のcontext panelへ移動して戻ったとき、チャットのスクロール位置と提案・制作の展開状態を保持する。

## 実バックエンドとReact UI による確認

条件は、macOS debug、48 kHz、headless NullBackend、隔離したprojectである。`floatctl launch --project P --new-project --no-audio --http-port 0` で起動した。共通Agent APIで、制作sessionと、独立したLead/Bassの候補のwork branchを作成した。`npm run floatui -- --project P --port 1456 open` で実バックエンドに接続した。その後、Partnerから同じ画面の「制作」へ移動し、Leadのみを選択して採用した。

- `floatui snapshot` と `floatctl query_state` は、どちらもrevision 1で、Leadの候補の1 trackを示した。Bassの候補は本体に追加されなかった。
- History→Partnerへ画面を移動した後も、制作欄は展開されたままだった。入力欄は同じ画面のfooterにある。
- UIのerrorは0件である。機械的な記録は `tmp/shared-production/unified-ui/acceptance-report.json` にある。
- 画像は `tmp/shared-production/unified-ui/selected.png`、`adopted.png`、`unified-chat-final.png` にある。この画像は、操作と状態の表示を確かめたものである。音楽の品質を証明するものではない。
- 生成物はコミットしない。

## 自動チェック

- `npm run build` は成功した。
- `npm test` は、69ファイル・646テストと、Node sidecar tests 11件が成功した。
- `FLOAT_UI_TEST_PORT=1455 npx playwright test --reporter=line` は、Chromium 65/65が成功した（32.2秒）。
- ProductionPanelの回帰テストでは、次を確認した。core revisionが変わらなくても、実行に紐づく制作sessionを表示する。生成Aの後に手動でBを選び、通常のrefreshでもBを維持する。新規Cへ移動する。初期一覧の遅延中にCが生成される場合、Cの取得待ち中にBを手動選択しても、画面往復後のB保持を確認する。
- ブラウザの追加・更新の回帰テストでは、次を確認した。provider未設定時の制作と候補へのアクセス。部分選択。Skills本文の折りたたみ。長文と再試行。待機中のHistory→PartnerでscrollTop=50が保持されること。入力欄が画面内に配置されること。

初回のブラウザ確認で、制作内容を下にスクロールすると、stickyの入力欄が画面外へ消える不具合が見つかった。入力欄をスクロール領域の外へ移し、回帰検証した。旧タブを前提としたテストは、新しい同画面の操作へ更新した。fixtureの共通Agent APIには、型に沿う空の結果を追加した。assertionを無効化して通す修正は行っていない。

Rust、Command、schema、権限の変更はない。基盤と実LLMでの編集・測定は、[共通制作基盤の検証](shared-production-skills-2026-10-08.md)を参照する。この確認はChromiumで行った。WKWebView固有の動作は、今回は確認していない。
