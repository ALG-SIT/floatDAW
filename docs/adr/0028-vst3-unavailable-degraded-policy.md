# ADR-0028: VST3が利用できない場合のdegraded方針

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

deterministic sandbox fixtureにはローカル相当の処理があるが、SDK-backed VST3はまだない。無音やdeterministic gainを暗黙に代入すると、要求されたプラグインを処理していないプレビューが正確な結果に見えてしまう。

## 決定

`vst3:dev.floatdaw.sandbox-gain`は、将来SDK-backed tenantに使う名前として予約する。その実装ができるまでは、グラフ compile時に`plugin_unavailable`を返してnodeをbypassし、既存警告経路を通じて`PreviewFidelity::Degraded`として示す。

deterministic テスト fixtureの名前はVST3と誤認されないよう、child tenantを`builtin-test:dev.floatdaw.sandbox-gain`、グラフ fixture IDを`dev.floatdaw.sandbox-gain-test`に変更する。

## 理由

要求されたプラグインを別の処理で置き換えると、プレビューの忠実度を誤って伝える。利用不能を明示すれば、実際のVST3処理とテスト fixtureを区別できる。

## 影響

- 実VST3が利用できない状態を表示し、偽のプロセッサーを無言で挿入しない。
- deterministic トランスポート テストは、VST3を名乗らないtenant名で継続できる。
- UI固有のhealth表示はTask 0019の対象とする。
