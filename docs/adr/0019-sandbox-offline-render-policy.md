# ADR-0019: Sandboxのoffline レンダリング方針

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

現在、offline プレビュー、compare プレビュー、A/B レンダリングは`CompiledGraph`の意味を共有する。sandboxを導入すると、child processの実時間に依存しないoffline駆動方式を定義しない限り、offlineとRTの結果が一致するという前提を使えない。

## 決定

offline レンダリングでsandbox tenantを同期駆動できるのは、そのtenantが決定的な固定block処理を行い、wall-clock上のchild process timingに依存しない場合に限る。それ以外のプレビューは`PreviewFidelity::Degraded`とし、警告を明示する。

Task 0016のsandbox-gain tenantは決定的であり、offlineとRTで同じグラフ経路を使う。SDKを使う実VST3のoffline駆動は、sandbox内でblockを同期的に処理できるようになるまで延期する。

## 理由

wall-clock timingに依存するprocessを同期的に再現できると仮定せず、再現性を確認できないプレビューの精度を利用者へ明示する。

## 影響

- プラグインなしと決定的sandbox-gain経路では、offline/RTのbit-exact性を維持する。
- 任意の第三者VST3に対するoffline レンダリングの対応は主張しない。
- 非対応sandbox tenantを使った場合、後続変更で`render_preview`と`compare_preview`がdegradation 警告を返す必要がある。
