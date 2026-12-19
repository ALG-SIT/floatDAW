# コントリビューションガイド

Float DAWへの貢献を歓迎します。

## 開発環境

ビルド、テスト、開発サーバーの手順は[開発ガイド](docs/development.md)にまとめています。設計の境界、品質ゲート、レビューの基準は[AGENTS.md](AGENTS.md)に定めています。文書の入口は[文書一覧](docs/README.md)です。

## ブランチとPullRequest

1. 大きな変更は、先にIssueで相談してください。
2. 最新の`main`から短いブランチを作ります。`main`へ直接pushしません。
3. 変更はレビューしやすい論理単位でコミットします。件名は`fix:`、`feat:`、`docs:`、`test:`、`refactor:`、`chore:`のいずれかで始めます。
4. Pull Requestを作り、何を、なぜ変えたか、どう検証したかを書きます。PRの説明は日本語か英語で書いてください。
5. CIが通ることを確認します。変更範囲に応じたテストを手元で実行し、実行できなかったものはPRに理由を書いてください。
6. レビューの指摘に対応してからマージします。

## ライセンス

このリポジトリは[Apache-2.0](LICENSE)で公開しています。Pull Requestとして提供された寄稿は、Apache-2.0のもとで提供されたものとして扱います。

## 脆弱性の報告

脆弱性は公開のIssueではなく、[SECURITY.md](SECURITY.md)の方法で報告してください。

## English summary

- Setup and test instructions: [docs/development.md](docs/development.md). Engineering rules and quality gates: [AGENTS.md](AGENTS.md) (Japanese).
- Branch from the latest `main`, keep commits focused, and prefix subjects with `fix:`, `feat:`, `docs:`, `test:`, `refactor:` or `chore:`.
- Open a pull request describing what changed, why, and how you verified it. Japanese or English is fine. CI must pass.
- Contributions are provided under the Apache-2.0 license ([LICENSE](LICENSE)).
- Report vulnerabilities privately; see [SECURITY.md](SECURITY.md).
