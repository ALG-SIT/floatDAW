# GitHub Actionsの実行費用とキャッシュ

CIはmainへのpushとPull Requestで起動する。通常の作業ブランチへのpushでは起動しない。Releaseは`v*`タグと手動実行だけで起動する。

## 文書変更の扱い

`changes`ジョブで差分判定の回帰テストを実行し、Gitの差分を確認する。変更が`docs/`配下の`.md`またはルート直下の`.md`だけなら、既存のplatform-build、test、miri、agent-acceptanceを省略する。ワークフロー自体にはpath filterを付けず、既存のチェック名を維持する。

PRではmerge baseからhead、pushではbeforeからafterを比較する。renameは旧・新パスの両方を判定する。空差分、未対応イベント、コミット不足、差分取得失敗、判定ジョブ失敗は全検証を実行する。コード、lockfile、設定、スクリプト、docs内のMarkdown以外は全検証の対象になる。履歴取得はchangesジョブだけで行う。

差分判定を変更した場合は次を実行する。

```sh
python3 -m unittest discover -s scripts -p test_ci_changes.py
actionlint .github/workflows/ci.yml .github/workflows/release.yml
```

## キャッシュ

- CIのRustキャッシュはmainだけで保存し、PRでは復元する。OSとジョブ別の既存キーを維持する。
- npm/pipはlockfile/requirementsに基づくダウンロードキャッシュを維持する。Playwrightはdesktopのlockfileが変わるまでChromiumを再利用する。OSの依存パッケージは毎回確認する。
- Playwrightは`actions/cache/restore`で復元し、保存はmainでcache missのときだけ行う。
  PRではmainのキャッシュを読み、lockfileが変わった場合はブラウザをインストールして
  テストするがPR専用アーカイブは保存しない。既存キーを維持する。
- Miriはローカルでゲートが通った`nightly-2026-06-11`に固定する。更新時はMiriゲートを検証してから日付を変更する。
- ReleaseのRustキャッシュは`v2-release`を使う。mainの手動実行でだけ保存し、タグでは復元のみ行う。異なるタグのキャッシュは共有できる前提にしない。

リリース準備でmainのReleaseを手動実行し、`publish=false`で正常にビルドした場合、そのキャッシュを後続タグで復元できる。キャッシュを作るためだけの定期ビルドは追加しない。初回、toolchain更新、依存変更、キャッシュの失効時にはcold buildが必要になる。

## 実行上限と確認

整形チェックはRust toolchain準備の直後、ClippyはRustキャッシュ復元の直後に実行する。
失敗した変更ではPython/npm導入やテスト実行へ進まない。成功時の検証範囲・ジョブは
省略しない。mainの再検証も維持する。
engineのlibテストもClippy直後に実行する。sandboxのロックメモリー解放などの
回帰をworkspace全テストのビルド前に検出する。ランナーのmemlock上限は変更せず表示し、
後続のworkspace全体テストも維持する。
同じ段階でVST3 scannerのIPCテストも先に実行する。fixtureの早期終了などを
全workspaceのビルド前に検出し、タイムアウト・不完全応答・crashの判定は維持する。

ジョブの上限はchanges 5分、platform-build 30分、test 60分、Miri 30分、agent-acceptance 45分、Release 60分。これらは無制限な継続を防ぐ上限であり、測定済みの最適値ではない。正常なcold buildが上限に達する場合はログと所要時間を確認して調整する。PRの古い実行をキャンセルする既存設定、artifactの保持期間7日/14日は維持する。

## 測定資料

当時のキャッシュ量と検証結果は[2026年10月のCI測定](archive/ci-measurements-2026-10.md)を参照する。
