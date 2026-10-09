# オートメーションレーン UI 実装レポート

## 1. 実装内容

- **トラック展開式のオートメーションレーン表示**
  - `TrackHeader` に、オートメーションを展開するための「A」のトグルボタンを加えた。
  - トグルが有効（展開）のとき、そのトラックの下部に、オートメーションのレーンと新規作成の UI を表示する。
  - レーンごとに、パラメータ名と、パラメータのメタデータ（`ParameterMetadata`）から得た値域（最小値と最大値）を表示する。
- **新規のオートメーションレーンの作成 UI**
  - トラックのエフェクトチェーンにあるパラメータのうち、まだレーンがないものを、ドロップダウンから選ぶ。初期のポイントとして現在のエフェクトのパラメータ値を、`add_automation_point` で追加し、新規のレーンを作る。
- **ポイントの編集**
  - レーン内の空いている領域をクリックすると、ポイントを追加する（`AddAutomationPoint`）。
  - 既存のポイントは丸いハンドルで表示する。ドラッグで時間（X 座標）と値（Y 座標）を変更できる。ドラッグ中は UI のローカルで位置を表示し、ドラッグが終わったときに、バッチで更新のコマンドを送る。操作を軽くするためである。
  - ポイントを右クリックして削除できる。
  - 「オートメーションクリア」ボタンで、レーン内のすべてのポイントを一括で消去する（`ClearAutomation`）。
- **グリッドのスナップへの追従**
  - ポイントの追加とドラッグによる移動は、タイムラインの既存のスナップ設定（`snapMode`、`quantize`）に従う。Alt キー（macOS の Option キー）を押しながら操作すると、スナップを一時的に切る。
- **描画とレイアウトの同期**
  - `Timeline.tsx` と `WebGL2Renderer.ts` に `trackLayouts` の仕組みを加えた。トラックの展開状態に応じて、各トラックの縦位置（`top`）と高さ（`height`）を計算する。
  - WebGL のトラック背景、クリップの波形、2D オーバーレイのクリップ名のラベルは、レーンの展開に応じてずれることなく描画される。
  - オートメーションのレーン自体（折れ線とポイントのハンドル）は、絶対配置の SVG レイヤーとして DOM で実装した。ドラッグ操作と相性がよく、応答性を保つ。
- **i18n**
  - ja、en、ko、de の4ロケール（`en.ts`、`ja.ts`、`ko.ts`、`de.ts`）に、新しい文言のキーを加えた（`automation.toggle`、`automation.addPoint`、`automation.clear`、`automation.paramSelect`、`automation.noParams`、`automation.clearConfirm`）。

## 2. 設計判断（AutomationTarget の扱い）

- **AutomationTarget の定義**
  - `crates/float-core/src/command.rs` とフロントエンドの型定義から、オートメーションのターゲットの表現は `instance_id:param_id` の形式である（`instance_id` はエフェクトのインスタンスの UUID、`param_id` はパラメータの ID に対応する）。
  - トラックのボリューム（gain_db）とパン（pan）は、エフェクトのチェーン（`effects`）に含まれない。そのためこの版では、既存のエフェクト（builtin を含む）のパラメータだけを対象とした。Rust 側の定義を変えずに動き、エンジン側のロジックとも一貫する。
  - この制約は 0067 で解消した（トラックのフェーダーと Pan のターゲットを追加）。
- **削除とドラッグ移動のバッチ**
  - この時点の Rust 側には、個別のポイントを削除・変更する専用のコマンドがなかった。そのため、ポイントの削除とドラッグによる移動は、次の操作を1つの `Batch` にまとめて実行する。これにより、1回の操作で完全に動作する undo / redo を実現した。
    1. `clear_automation` で、該当するターゲットの全ポイントを消去する。
    2. 残す（または移動後の）すべてのポイントを時間順に並べ、`add_automation_point` で順に追加する。

## 3. 変更ファイル一覧

- `apps/desktop/src/App.tsx`（展開トグルの状態の管理、追加とクリアのコマンドの実行）
- `apps/desktop/src/Timeline.tsx`（動的なレイアウトの計算、SVG のオートメーションレーンの描画、ポイント編集のイベント処理）
- `apps/desktop/src/WebGL2Renderer.ts`（動的なレイアウトを考慮した、トラック背景とクリップ・テキストの描画）
- `apps/desktop/src/types.ts`（`Command` 型に `set_automation_curve` と `clear_automation` を追加）
- `apps/desktop/src/components/TrackHeader.tsx`（トグルボタン、パラメータ選択のドロップダウン、オートメーション一覧の描画）
- `apps/desktop/src/locales/de.ts`（ドイツ語の訳を追加）
- `apps/desktop/src/locales/en.ts`（英語の訳を追加）
- `apps/desktop/src/locales/ja.ts`（日本語の訳を追加）
- `apps/desktop/src/locales/ko.ts`（韓国語の訳を追加）
- `apps/desktop/src/Timeline.test.tsx`（型の更新、座標と値の変換ロジックの単体テストを追加）
- `apps/desktop/src/components/TrackHeader.test.tsx`（型の更新）

## 4. テストの結果

実装時点（0062）の結果である。

- TypeScript の型チェック：`npx tsc -b`：成功
- プロダクションのビルド：`npm run build`：成功（Vite のビルドが完了）
- 単体テスト：`npx vitest run`：成功（59件すべて成功。新設した `Automation UI helper tests` も成功）

## 5. 残課題

- トラックの gain / pan のターゲットは対象外である。0067 で対応済み。
- 表示、作成、編集、描画、undo / redo、i18n は実装済みである。tsc、build、test は成功している。
