# 0078 Desktop layout and project-open reliability

## 目的

ユーザー実機で確認された次の回帰を、実際の起動・復元経路と現行UI実装に対して修正する。

1. DAW起動後に既存 `.floatproj` を開くと、プロジェクトUIが表示されず空白または待機画面のままになる。特に、空プロジェクトを表示中の既存プロセスへFinderから別の `.floatproj` を開いた場合も対象とする。
2. 空のプロジェクトで `EmptyTimelinePrompt` がタイムルーラーや左のトラックヘッダーへ重なる。
3. 下部のミキサー／デバイスチェーン／ピアノロール／クリップ領域をマウスで高さ変更できない。
4. 左ブラウザを × で閉じたあと、広い画面では再表示の入口が消える。

## 設計境界

- UI表示の修正で `CommandBus` を迂回したプロジェクト変更経路を作らない。
- 既存の revision/resync/listener fencing を弱めない。既存プロジェクトの起動問題はタイムアウト延長や無限ポーリングで隠さず、失敗状態をユーザーへ表示する。
- cold openだけでなくwarm open（既に `DesktopRuntime` が存在する状態の `RunEvent::Opened`）を正式に扱う。安全なruntime/project hot swapが現構造で成立しない場合は、保存状態を確認した上で対象projectを引数に新プロセスへhandoffして現プロセスを終了する等、単一project所有権を壊さない方式を採る。未保存変更を黙って破棄しない。ユーザーがCancelした場合は現projectを維持する。
- 空状態プロンプトはタイムラインの編集領域だけに属し、タイムルーラー、トラックヘッダー、追加トラック行、スクロールバーを覆わない。
- 下部領域の高さ変更は横方向セパレータとして実装し、pointer capture/cancel、キーボード操作、アクセシブル名、上下双方の最小高、ウィンドウリサイズ時clampを持つ。
- レイアウト値はローカルUI設定として永続化してよいが、プロジェクトデータには含めない。
- ブラウザ再表示は閉じた直後から常に発見可能にする。上部ボタンに加えて既存のViewメニュー／コマンドパレットへ自然に接続できる場合は接続する。
- 添付スクリーンショットに見えるデバッグ用スタイル（赤いペイン、`height: 1px` 等）が残存する場合は除去する。

## 実装前調査

- `0701dc5` 時点のclean mainを基準に、`3449bd9`、`5704741`、`0380b4b`、`bb98e9f` の関連差分とテストを読む。
- 既存プロジェクト起動は、バックエンドの `wait_until_ready`、runtime state公開、WebViewの初回 `query_state`、launch document selection、`.floatproj` document package openの順に観測し、どこで停止しているか証拠を残す。あわせて0076報告の既知制約「起動済みappで別projectを開くmulti-document / hot swapは未実装」と、現行 `RunEvent::Opened` の `DesktopRuntime` 存在時の分岐を確認する。
- `apps/desktop/src/styles.css` の重複定義とメディアクエリを監査する。後勝ちCSSによる既存修正の無効化を疑う。

## 受け入れ条件

1. 有効な既存 `.floatproj` をlaunch documentとしてcold openすると、保存されたトラック／クリップを含む `DesktopState` が表示される。既に空または別projectを表示中のアプリへFinderからwarm openした場合も、未保存変更の保護を経て対象projectへ切り替わる（安全な再起動handoffでもよい）。失敗時は空白ではなく原因と再試行導線が表示される。
2. 新規の空プロジェクトで案内カードの上端はルーラー下、左端はトラックヘッダー右にあり、リサイズ・スクロール・狭幅でも重ならない。
3. 下部ドックの上端をドラッグして高さを変更できる。ページ再読込後も妥当な値を復元し、狭いウィンドウではタイムラインと下部ドック双方の最小高を守る。キーボードでも10px単位等で変更できる。
4. ブラウザを閉じると上部に明示的な「ブラウザを開く」ボタンが現れ、1操作で復元できる。再度閉じても繰り返し動作する。
5. 既存の左右パネルリサイズ、timeline pointer操作、AI dock、status barを壊さない。
6. 回帰テストに、広幅／狭幅、browser open/closed、empty/non-empty、bottom height clamp、既存projectのcold open、warm open、warm open時の未保存変更Cancelを含める。

## 検証

- `cd apps/desktop && npm test`
- `cd apps/desktop && npx tsc -b`
- `cd apps/desktop && npm run build`
- 対象Rustテスト（startup/facade/document package）
- 可能なら実Tauri起動または既存WDIOで「既存プロジェクト起動」「空プロジェクト」「パネル再表示」「下部ドラッグ」を確認し、スクリーンショットを報告書へ記録する。

## Partial = Failure

CSSだけ整えて既存プロジェクトの空白原因を未特定のままにする、または下部ドックを固定プリセット切替だけにするのは未完了。4症状すべてがテスト可能な状態で閉じること。

## 成果物

- コード・テスト
- `docs/reports/0078_desktop_layout_and_project_open_reliability_report.md`
