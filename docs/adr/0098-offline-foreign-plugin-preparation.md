# ADR-0098: オフライン描画前に未準備の外部プロセッサーを準備する

- Status: Accepted
- Date: 2026-10-03
- Amends: ADR-0094のoffline インスタンス pool/reset契約

## 背景

offline poolはsandboxのhealthを確認すると、wall timeより速く描画を始めていた。READY/heartbeatはhostの応答性を示すが、vendorのpreset/sample読み込み完了は示さない。保存済みMassive X Bassy Circuitは初回192000-frame プレビューが無音だったが、offline インスタンスを保持した後の描画は-17.96 LUFSだった。またVST3 resetのたびにcomponentをdeactivate/activateするとvendor資源が解放される可能性があるため、通常のprocessing履歴resetと分ける必要がある。

## 決定

直列化されたoffline poolを維持する。新しい外部プロセッサーごとに初回描画前、プロジェクト サンプル レートの無音入力 busをoffline ワーカーへ送り、最大5秒のwall-time準備時間を設ける。待機中プロセッサー間でこの予算を共有し、プロジェクト MIDI、automation、トランスポート、audio コールバックを動かさない。child main loopはmessage処理を続ける。既存のblock単位sandbox waitとhealth 期限も維持する。health wait中と準備block間の最大10ms刻みでexport cancellationを確認する。実行中blockは既存期限を使い、未完了準備を完了扱いにしない。

準備済み識別子は保持中のArc 識別情報で管理する。インスタンス ID単独や再利用され得るraw addressを使わない。同一プロセッサーは後続レンダリング、arrangement edit、stem出力でも保持する。状態・パラメーター・configuration変更でcompilerが新プロセッサーを作れば新たな準備時間を設ける。準備前にgraph-local stagingを作り直し、準備出力が選択範囲をずらさないようレンダリング履歴をresetする。

VST3通常resetはcomponent activation/stateを維持して`setProcessing(false/true)`を呼ぶ。activationを要する実際の`restartComponent`要求は従来のfull restart パスを使う。All-notes-offはsandbox resetに残す。内蔵プロセッサー reset、グラフ processing、golden audioは変更しない。

共通のvendor load-complete信号はない。無音出力、animated restart flag、状態 size安定だけで準備完了と判定しない。予算後も有効な外部プロセッサー（保持済みを含む）ごとに、プレビュー 警告とExportProgressへ`plugin_load_readiness_unverified:<instance UUID>`を含める。既存のdegraded flagは警告を伴う出力を示し、UIも読み込み不確実性を表示する。responsiveでも5秒を超えるloaderは無音を出し得るため、この警告を準備検出や回避成功として扱わない。応答しないhostは明示的に失敗させ、vendor固有のheuristicは導入しない。

## 理由と制約

background poolはRT起動と競合し、edit/save状態のversion 検査条件とcancellationが別途必要になるうえ、準備を証明しないため延期する。無音検知による再試行は正当な無音音源を誤判定し、note/automationを繰り返すため行わない。5秒は一般的な上限付き待機であり任意libraryの保証ではない。費用は新規外部インスタンスに限る。テストと実機結果ではcold初回とwarm再試行を区別する。

CommandBus、永続スキーマ、RPC method、依存、RT コールバックは変更しない。VST3 reset変更の適用にはparentとchild双方の再buildが必要である。

## 検証

Engine テストは復元後にwall time経過で利用可能になるプロセッサーを模擬し、cold時の無音と初回音声、保持出力/identity、予算警告、cancellationを確認する。SDK AGain 状態 roundtripで複数resetを検証する。既存`golden_render_0082` gateで内蔵音声の決定性を確認する。実機cold preview/exportの測定と未解決点は`docs/reports/2026-10-03-offline-foreign-plugin-preparation.md`に記録する。
