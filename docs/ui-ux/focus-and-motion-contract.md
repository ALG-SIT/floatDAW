# Focus and Motion Contract

## Focus order

通常画面の主要リージョンは次の順に移動する。

1. Transport
2. Add／Browser
3. Track headers and Timeline
4. Context Inspector and Device chain
5. AI dock and draft plan
6. Status bar

目的ベース開始画面と設定はmodal dialogである。開いた直後は先頭の意味ある操作へ
focusし、Tab／Shift+Tabをdialog内に閉じ込め、Escapeで閉じ、呼び出し元へfocusを戻す。

## Keyboard contracts

- Knob／slider: Arrowで小刻み、Shift+ArrowとPage Up／Downで大刻み、Home／Endで端値。
- Tab list: tab roleとselected stateを公開し、active panelと対応付ける。
- Track header: mute、solo、arm、current selectionを押下状態として公開する。
- AI plan: step checkbox、strength slider、preview、apply、cancelの順に到達する。
- 状態変化: AI execution、採用、失敗、outdatedをpolite live regionで通知する。

## Motion tokens

| Token | Duration | 用途 |
|---|---:|---|
| `--motion-instant` | 0 ms | 選択、transport、直接操作 |
| `--motion-press` | 120 ms | button feedback、opacity、color |
| `--motion-popover` | 160 ms | menu、tooltip、small overlay |
| `--motion-panel` | 220 ms | 低頻度のpanel出現 |

直接操作にinertia、bounce、overshootを使わない。メーターとplayheadは状態可視化なので
更新を維持するが、装飾目的の連続animationは追加しない。

`prefers-reduced-motion: reduce` ではtransform移動を無効にし、必要な状態遷移は
120 ms以下のopacity／color／background／border、または即時切替へ置き換える。
