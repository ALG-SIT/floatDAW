# 0066 Phase 6 UI配線 (サイクル再生UI + pre/post センドUI)

## 目的
0064 (エンジン側サイクル再生+ノートチェイス) と 0065 (pre/post fader センド) で
実装されたエンジン/コア機能をUIから操作可能にする。

## 実装対象
1. **サイクル再生UI**
   - ルーラー上のループブレース (ドラッグで範囲設定、既存snapに追従) — Timeline.tsx
   - トランスポートにサイクル on/off トグル (既存 L ショートカットとの整合を確認し、
     クリップループと衝突する場合はサイクルに割当て直す) — App.tsx topbar
   - facade が露出する loop 状態の表示反映
2. **pre/post センドUI**
   - センド一覧UI (mixer/device dock) に pre/post 切替トグル
   - Bus→Bus センド作成をUIから可能に (0065で許可済み。循環時の
     RoutingViolation エラーメッセージ表示)
3. i18n 4ロケール、既存ショートカット一覧への追記 (該当する場合)

## 受け入れ条件
- ループ範囲をルーラーでドラッグ設定→サイクルon→再生で反復再生される
- センドのpre/post切替が再生音に反映される (preはフェーダー操作の影響を受けない)
- `npx tsc -b && npm run build && npx vitest run` + cargo 全suite 全緑

## 備考
0063/0064/0065 マージ後に実施。担当は Claude 直接または Antigravity (判断は Claude)。
