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

2026-10-03にGitHub APIで確認したキャッシュは16件 / 5,285,109,928 bytes。
既存PRのログでもmainのRustキャッシュを復元していた。容量上限に迫っていないため
既存キャッシュの削除やキー変更は行わない。追加の節約策はPRでのPlaywright保存抑制と
失敗検知の前倒しで、正常実行時の時間短縮率は未測定。

変更後のworkflowはactionlint v1.7.12で検証成功。差分判定の既存unittestは
Windows上で6件中1件が、ファイル名に改行を含むfixtureを作れず失敗した。
判定スクリプトとそのテストは変更せず、Linuxの`changes`ジョブで全6件を検証する。

ジョブの上限はchanges 5分、platform-build 30分、test 60分、Miri 30分、agent-acceptance 45分、Release 60分。これらは無制限な継続を防ぐ上限であり、測定済みの最適値ではない。正常なcold buildが上限に達する場合はログと所要時間を確認して調整する。PRの古い実行をキャンセルする既存設定、artifactの保持期間7日/14日は維持する。

2026-10-01時点で、最新の既存CI実行はアカウントの支払いまたは利用上限により、ステップ開始前に拒否されていた。キャッシュ使用量も0件/0 bytesだった。今回の設定変更でアカウント側の制限は解除されない。復旧後の最初のコード変更CIで全ゲートの結果とcache restore/saveログを確認する。費用削減率とキャッシュ命中率は実行後に測定する。

今回のローカル検証: 差分判定のunittest 6件、actionlint v1.7.12による両workflowの構文検証、固定toolchainでのMiriゲート1件が成功した。Miriは既存targetの成果物との混在を避け、`CARGO_TARGET_DIR=target/miri-ci-pin cargo +nightly-2026-06-11 miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`で確認した。GitHub上の全ジョブとcache restore/saveは未検証。
