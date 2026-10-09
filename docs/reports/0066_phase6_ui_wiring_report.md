# 0066 Phase 6 UI 配線（サイクル再生 UI + pre/post センド UI）実装レポート

## 実装結果と詳細

本フェーズでは、エンジン側で実装済みのサイクル再生（ループ再生）、ノートチェイス、pre/post フェーダーのセンド、Bus → Bus のセンドを、フロントエンド UI から操作・設定できるように配線した。

### 1. サイクル再生 UI の配線

- **ルーラー上のループ範囲のドラッグ設定（`Timeline.tsx`）**
  - ルーラー領域（`y < RULER_HEIGHT_PX`）での Pointer ドラッグ操作を実装した。グリッドの `quantize`（スナップ設定）に追従して、ループの開始点（`loop_start`）と終了点（`loop_end`）を設定できる。
  - **履歴の設計**：ドラッグ中（`PointerMove`）は、React のローカル状態（`loopDragStart`、`draggedLoopEnd`）を用いて WebGL2Renderer に一時的なループ領域のデータを渡し、リアルタイムのプレビューを表示する。ドラッグ終了時（`PointerUp`）に初めて `SetLoopRegion` コマンドを一括で適用（`onApplyBatch`）する。これにより、ドラッグの移動ごとの細切れな undo / redo 履歴は発生しない。
- **トランスポートのサイクルトグル（`App.tsx`）**
  - topbar のトランスポートにあるループトグルボタン（`🔁`）と、キーボードショートカット `L` によるループの有効・無効の切り替えを、既存の `transport_control` 経由の直接更新から、プロジェクトの永続的な構造化コマンドである `SetLoopRegion` を commit（`applyBatch`）するフローに書き換えた。
  - これにより、サイクル状態のトグルは、プロジェクトの履歴、保存、undo / redo の各経路に一貫して接続された。
- **facade のループ状態の表示反映**
  - Tauri 側から公開される `loopEnabled`、`loopStart`、`loopEnd` を、`Timeline` の React props と WebGL レンダラーの描画パラメータに配線した。初期ロード時と undo 実行時にも、ループブレースが正しく描画される。

### 2. pre/post センド UI の配線

- **センド一覧 UI の統合（`App.tsx`）**
  - ミキサービュー（`bottomTab === "mixer"`）とデバイスドック（`bottomTab === "device"`）の両方に、各トラックからのセンド（`SendRoute`）を表示・操作する「Sends」UI を構築した。
  - センドゲインのノブは、他のミキサーパラメータと同様に、ドラッグ中は `sendsDraft` に値を退避させ、ドラッグ終了時に `UpsertSend` コマンドを適用する。操作の滑らかさと整合性を両立させる。
- **pre/post フェーダーの切り替えトグル**
  - センドの行に「PRE/POST」のフェーダー切り替えトグルを追加し、`pre_fader: bool` を更新する `UpsertSend` コマンドに接続した。これにより、pre-fader のセンドはフェーダー調整とミュートの影響を受けない。
- **Bus → Bus センドの作成 UI**
  - トラックのセンド追加のセレクトボックスから、他の Bus トラック宛てのセンドを作成できるようにした（0065 の一般化要件をカバーする）。
  - **循環ルーティングの防御**：A → B → A のような循環のフィードバックを形成するセンドを作ろうとすると、Tauri（Core）側で `CommandError::RoutingViolation` が発生する。このエラーはフロントエンドのエラーインジケータ（`ui.error`）を通してユーザーに表示されることを確認した。

### 3. 多言語対応（i18n、4ロケール）

- 英語（`en.ts`）、日本語（`ja.ts`）、韓国語（`ko.ts`）、ドイツ語（`de.ts`）の4ロケール辞書に、今回追加したセンド操作の項目を記述した。
  - `track.sends`
  - `track.addSend`
  - `track.prePost`
  - `track.removeSend`

### 4. 既存の `L` ショートカットの割り当て確認

- `App.tsx` の既存コードを調べた結果、`L` キーのショートカットはトランスポートのループ再生トグル（`toggleLoop`）に割り当てられていた。
- 一方、オーディオクリップのループ（`SetClipLoop` コマンド）にはショートカットが割り当てられておらず、`ClipInspector` 内のチェックボックスでのみ提供されていた。
- したがって、`L` ショートカットはサイクルトグルと一致しており、クリップループとの衝突や再割り当ては不要である。

## 検証結果

実装時点（0066）で次を実行し、いずれも成功した。

1. **TypeScript のコンパイルとビルド**
   `apps/desktop` ディレクトリでの `npm run build`（`tsc -b && vite build`）：成功。TypeScript の型チェックを通過し、production bundle がビルドされた。
2. **Vitest のテストスイート**
   `apps/desktop` ディレクトリでの `npx vitest run`：成功（66 tests passed）。
3. **Cargo のテストスイート**
   リポジトリルートでの `cargo test -- --test-threads=1`：成功（全テストが通過）。
