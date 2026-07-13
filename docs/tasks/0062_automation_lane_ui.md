# 0062 オートメーションレーンUI

## 目的
エンジン・Commandは対応済みなのにUIが存在しないオートメーション編集を実装し、
人間がUIからトラック/エフェクトパラメータの時間変化を編集できるようにする。

## 背景 (Claude調査済みの現状)
- `crates/float-core/src/command.rs` に `AddAutomationPoint` / `SetAutomationCurve` /
  `ClearAutomation` が実装済み。エンジン (`crates/float-engine/src/graph.rs`) は
  CompiledAutomation として再生に反映済み。
- フロントエンドは `apps/desktop/src/types.ts` の `TrackDetail.automation:
  AutomationLane[]` でレーンを既に受信している。command kind は
  `add_automation_point` のみ定義済みで、curve/clear の kind が未定義の可能性が高い。
  Rust側 serde 表現を必ず確認して正確にミラーすること。
- AutomationTarget の構造 (instance_id / stable_slot_id / plugin_id / param_id) と、
  トラックの volume/pan を対象にする方法を command.rs / project.rs で調査すること。
  トラックgain/pan用の特別なターゲット表現が無い場合は、既存エフェクト
  (builtin含む) のパラメータのみを対象として実装し、その旨を報告書に明記。

## 実装対象
1. トラック展開式オートメーションレーン表示 (Timeline内、トラック行の下に展開)
   - TrackHeader に展開トグル (A ボタン等)。展開状態はUIローカルステートで良い
   - レーンごとに対象パラメータ名と値域を表示
2. レーン新規作成UI: 対象パラメータ選択 (トラックのエフェクトチェーンのパラメータ一覧
   から選択)
3. ポイント編集: クリックで追加 (AddAutomationPoint)、ドラッグで移動 (削除+追加の
   バッチ or 専用コマンドがあれば使用)、右クリック/Deleteで削除、カーブ形状変更
   (SetAutomationCurve)、レーン全消去 (ClearAutomation)
4. 描画: 既存のTimelineレンダリング方式 (WebGL2/DOM) に整合する方式で、値カーブの
   折れ線+ポイントハンドルを描画。グリッドスナップ (既存snap設定) に追従
5. undo/redo が既存の command batch 機構で正しく動くこと
6. i18n: 新規文言は4ロケール (ja/en/ko/de) 全てに追加 (型でキー一致が強制される)

## 変更可能範囲
- `apps/desktop/src/` (Timeline.tsx, 新規コンポーネント, types.ts, state.ts, locales/,
  styles.css, components/TrackHeader.tsx)
- **変更禁止**: `crates/` 全域および `apps/desktop/src-tauri/` 全域 (並行タスク0065が
  エンジン側を編集中のため絶対禁止。必要なデータは TrackDetail.automation として
  スナップショットに既に含まれている)。
  `apps/desktop/src/App.tsx` の PianoRoll / ClipInspector / SynthDevice 関連区画も
  変更禁止 (後続タスク0063が刷新するため)。App.tsx への変更は最小限に留める。
  不足があって実装不能な項目は、回避せず報告書に「未実装+理由」を明記すること。

## 受け入れ条件 (全て必須)
1. UIからレーン作成→ポイント3点追加→カーブ変更→再生でパラメータが時間変化する
   一連の操作が可能 (エフェクトパラメータで確認)
2. ポイントのドラッグ移動・削除・レーンクリアが動作し、全操作がundo/redo可能
3. `cd apps/desktop && npx tsc -b && npm run build && npx vitest run` 全緑
   (cargo 系の検証は並行タスクがあるため実行不要。Claude が統合後に実施する)
4. 新規UIロジック (座標⇔時間/値変換、スナップ) に vitest ユニットテストを追加

## 禁止事項
- 勝手な commit / push / reset / clean
- 既存の未コミット変更の破壊、無関係な変更
- Command型の新設・変更 (既存語彙のみ使用)

## 終了時
`docs/reports/0062_automation_lane_ui_report.md` に、使用モデル、実装内容、
設計判断 (特にAutomationTargetの扱い)、変更ファイル一覧、テスト結果、
残課題、`git status --short` と `git diff --stat` の要約を記載すること。
