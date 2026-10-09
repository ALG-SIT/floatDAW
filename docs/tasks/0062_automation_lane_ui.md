# 0062 オートメーションレーンUI

## 目的
エンジン・Commandは対応済みなのにUIが存在しないオートメーション編集を実装し、
人間がUIからトラック/エフェクトパラメータの時間変化を編集できるようにする。

## 実装前の確認
- `crates/float-core/src/command.rs` と `crates/float-engine/src/graph.rs` を確認し、
  `AddAutomationPoint` / `SetAutomationCurve` / `ClearAutomation` と再生時の反映状況を調べる。
- `apps/desktop/src/types.ts` の `TrackDetail.automation: AutomationLane[]` と
  command kind の定義を確認する。Rust側のserde表現を正確に反映する。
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

4. 新規UIロジック (座標⇔時間/値変換、スナップ) に vitest ユニットテストを追加

## 禁止事項
- 勝手な commit / push / reset / clean
- Command型の新設・変更 (既存語彙のみ使用)

## 検証記録
`docs/reports/0062_automation_lane_ui_report.md` に、実装内容、
設計判断 (特にAutomationTargetの扱い)、変更ファイル一覧、テスト結果、
残課題、`git status --short` と `git diff --stat` の要約を記載すること。
