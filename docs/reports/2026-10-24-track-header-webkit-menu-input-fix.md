# WebKitでトラックメニューを操作できない問題の修正

トラックメニューの名前変更・色変更・複製・削除を、WebKitのマウス入力で実行できるようにした。画面下端やスクロール領域でメニューが切れる問題も修正した。

## 原因と修正

未修正ソースでは、項目の `mousedown` によってフォーカスが親の `article.track-header` へ移り、メニュー外への移動と判定された。メニューが `mouseup` より先に削除され、項目の `click` が発生しなかった。通常位置の実入力試験はChromiumで60/60成功、WebKitで0/60成功だった。

主ボタンによる押下時の既定フォーカス移動だけを抑え、操作は既存の `onClick` で一度だけ実行する。無効ボタンではWebKitが `mousedown` を省くため、無効項目への主ボタン `pointerdown` も限定して保護する。外側のpointer・focusによる閉鎖、キーボード操作、項目外で離したときの取消を維持した。

メニューと色パレットはbody portalで表示する。client座標で上下反転と画面端の制限を計算し、htmlとbodyのCSS zoomの積で固定位置・最大寸法へ換算する。リサイズと外側のスクロールで位置を更新し、内部スクロールとTab順序を保つ。Timelineやbackendの実装は変更していない。

## 検証

基準は `main@3e67cd91a363798c5e12cdc20c3939244a82c392`。対象の製品コード・テスト・ハーネスを固定して、表1の試験を実行した。表の各コマンドはexit 0で完了した。

| 試験 | 成功 |
| --- | ---: |
| Chromium／WebKitの通常物理入力matrix | 422/422 |
| htmlだけを拡大したmatrix | 102/102 |
| htmlとbodyの倍率を重ねたmatrix | 102/102 |
| 独立レビュー担当による境界・保持動作の再試験 | 18/18 |
| 最終ソース＋正規checkoutの実backendでの受け入れ | 6/6 |
| Vitest | 1,104件 |
| Node tests | 24件 |

表1　最終ソースの検証結果

通常matrixは、表示位置5条件、CSS zoom 100/125/150%、DPR 1/1.25/1.5と、4項目の操作を含む。長押し、微小移動、複数選択、無効項目、Tab／Shift+Tab／Escape、外側クリック・フォーカス、取消、ドラッグも確認した。root／mixed matrixには小さなviewportでの内部スクロールと実スウォッチ選択を含む。先行する1280×800と1920×1200の表示試験は各32/32成功した。

実backendの受け入れでは、WebKitから実座標で操作し、名前変更の保存、単一複製2→3トラック、複数複製3→5、削除取消5→5、削除承認5→4を確認した。更新操作はそれぞれ1回、取消は0回で、revisionと対象IDを読み戻した。色は製品仕様に従いブラウザーのlocalStorageから読み戻した。

独立レビューで発見したroot CSS zoomのP2は、html×bodyの実効倍率へ修正し、元の失敗条件で再試験して閉じた。最終判定は `ACCEPT`、security concernsとlogic errorsはともに0件だった。

`npm test`、`npm run build`、`git diff --check`と次のビルドも成功した。

```sh
cargo build --locked -p float-desktop --features custom-protocol --bins
```

最終ビルドと実backend試験の前後で製品ソースのhash一致を確認した。バイナリは `target/debug/float-desktop`、SHA-256は `31cf6e665820adfd2077f556e9d440c2f2a9f69df6ec5e4d494754df1499acf0`。

## 再実行と記録

物理入力の継続回帰試験は `apps/desktop/scripts/track-menu-input.mjs` にある。`--zoom-target body|root|nested` で拡大対象を指定できる。主な証拠は以下に保存した。

- `tmp/menu-input-repro/`：未修正ソースのブラウザー差とイベント順序
- `tmp/menu-input-rootzoom-fix/handoff.json`、`phase1/`：最終626ケース、RED→GREEN、固定ソースhash、コマンドと終了コード
- `tmp/menu-input-review-final/verdict.json`：独立レビューの最終判定
- `tmp/menu-parent-verify/final/`：親担当の全体テスト・ビルド・実backend再試験
- `tmp/menu-backend-accept/2026-10-24T01-39-40.525Z-819bc453/`：最終実backendのstate、更新リクエスト、画像、trace

中断した実行と検証用サーバーのポート競合は、成功集計に含めず履歴として保持した。正規backendの初回起動試験ではプラグイン走査中にUI待機が10秒で切れたため、待機上限を120秒にして同じ製品ソースで再実行し、6/6成功した。

## 確認範囲と配布

ブラウザー試験はPlaywrightのChromium／WebKitを使う。native WKWebView、OSの表示倍率、物理入力機器、ネイティブ確認ダイアログは確認範囲外である。Rust・IPC・権限・プロジェクト形式の実装は既存のまま維持した。

修正先はMac Studioの `/Volumes/FastSSD02/dev/floatAIDAW`、ローカル `main`。インストール済み `/Applications/Float DAW.app` の置換、アプリ再起動、push、GitHub Actionsは別操作として残した。利用者の制作物と設定は専用project・configで保全した。
