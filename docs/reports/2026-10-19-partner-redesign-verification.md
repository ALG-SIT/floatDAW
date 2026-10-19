# Partnerの会話画面とモデル選択

Partnerは会話中心のレイアウトと縦型の作業進捗を使う。対象ピッカーは表示せず、依頼は曲全体を参照する。接続済みの認証方法はアカウントメニューへまとめ、送信欄からモデルを選ぶ。

## 実接続

`float-desktop --headless --project tmp/partner-redesign/project --new-project --no-audio --automation-http-port 0`でバックエンドを起動した。専用Viteサーバーをポート15419で動かし、Codex内蔵ブラウザーから実際のReact UIを操作した。認証済みのローカルエージェントを利用した。

- Codex: セッションのモデルを変更し、元のモデルへ戻した。読み取り依頼で実行中・完了の進捗、詳細の開閉、返答を確認した。
- Claude: セッションのモデルを変更し、元のモデルへ戻した。認証方法のボタンがメニュー内に収まることを確認した。
- 会話を保持したままエージェントを切り替えた。
- Escapeでアカウントメニューを閉じてもPartnerは開いたままである。
- 1440 × 800、1024 × 768で表示した。モデル選択と送信欄の横方向のはみ出しはない。console errorは0件。
- 読み取り後のプロジェクトはrevision 1、track数0である。

画像は`tmp/partner-redesign/05-final-wide.png`、`04-claude-connected.png`、`06-narrow.png`に保存した。デザインの比較はルートの`design-qa.md`に記載した。

## 自動チェック

- `npm ci`、`npm run build`、`npm test`: 成功。Vitest 873件とsidecarテスト19件。
- `CARGO_INCREMENTAL=0 cargo fmt --all -- --check`: 成功。
- `CARGO_INCREMENTAL=0 cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `CARGO_INCREMENTAL=0 cargo test --workspace`: 成功。
- `CARGO_INCREMENTAL=0 cargo build -p float-desktop --bins`: 成功。
- ACPの対象テスト12件では、未広告のモデルと権限モードの変更を拒否することも確認した。
- フロントエンドではモデル変更の失敗・成功、認証方法の収納、設定通知による選択肢の更新、進捗表示、メニューのEscape処理を確認した。

新規ログイン、WKWebView固有の表示、Windows・Linuxの実機は確認範囲外である。変更はローカルで検証し、GitHub Actionsは実行していない。
