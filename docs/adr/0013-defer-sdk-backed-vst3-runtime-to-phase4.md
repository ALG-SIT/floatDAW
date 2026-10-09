# ADR-0013: SDKを使うVST3 ランタイムをPhase 4へ延期する

- 状態: 採用
- 日付: 2026-06-15
- 担当: Float DAWの保守担当者

## 背景

Phase 3では、独立した`float-vst3-scanner`子プロセス、JSON IPC、bundle検出、crash検出、異常終了fixtureを実装した。一方、既存の`Vst3Backend`は決定的なFloat DSPを使った実現可能性の確認用であり、VST3 component factory、component/controllerの組、パラメーター キュー、SDK stream 状態をロードしない。

SDKを使うランタイムを安全に完成させるには、別binaryとの境界、各OSのbundle loader、component/controllerのライフサイクル、状態 streamとの互換性、sandbox方針が必要である。これらはPhase 4のVST3実用化に属し、Phase 3のscanner隔離を確認する前提ではない。

## 決定

Phase 3で受け入れるVST3機能は、次に限定する。

- 別scanner processによる候補の検査
- 構造化IPC
- scanner crashの隔離
- 現行ランタイムがSDKを使わない実現可能性確認用の代替実装であることの明示
- 認証・提携を主張せず、VST3形式名を識別目的で使うこと

SDKを使うinstantiate、processing、パラメーター、状態対応はPhase 4へ移す。代替実装をVST3 hostまたはSDK実装として説明しない。

## 理由

scanner隔離の実証とSDK実装の完成を別の段階に分け、未実装のSDK機能を利用者向けの対応機能と誤認させない。

## 影響

- 上記の限定されたPhase 3範囲ではP3-12を達成とする。
- 実際のVST3再生を受け入れる前に、Phase 4で代替実装をSDK実装に置き換える。
- 後続ランタイムの方式にかかわらず、scannerは必要である。
