# HIGに基づくシンボル・進捗表示の見直し

## 参照した一次資料

Apple公式ページの本文を、Developer DocumentationのJSONでも確認したうえで、次の原則を適用した。

- [Icons](https://developer.apple.com/design/human-interface-guidelines/icons): 親しみのある意味、簡潔な形、寸法・線幅の一貫性、アクセシブルな名前。
- [Progress indicators](https://developer.apple.com/design/human-interface-guidelines/progress-indicators): 小さい領域の背景処理には円形を使う。進捗が分かったら確定値を表示する。処理の途中で円形とバーを切り替えない。
- [Buttons](https://developer.apple.com/design/human-interface-guidelines/buttons): 記号だけで伝わらない操作には短いラベルを付ける。強調する操作の数を絞る。
- [Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility): 色だけで状態を伝えない。動きを減らす設定と、操作対象の名前を維持する。

適用範囲: ネイティブHIGの考え方を既存のReact DAWに適用した。HIGへの全面準拠やVoiceOverの実機認証は含まない。

## 表示と操作の判断

| 場所 | 変更と理由 |
| --- | --- |
| 再生・停止・録音、Loop、メトロノーム、Snap | OSの絵文字フォントに依存しないベクターアイコンを使う。形と線幅を統一する。一般設定は歯車、メトロノームはメトロノームの形を使う。 |
| 開始案内、ブラウザ、検索、コマンドパレット | 操作の内容に合うアイコンとラベルを組み合わせる。全操作にCommandキー記号を付ける表現は廃止した。キーボードショートカットの⌘などは正しい記法なので残す。 |
| Humanize、Quantize、Legato、既定デバイス | サイコロ・Q・L・星を、意味が直接伝わるテキストに置き換える。選択後に使うノート処理は「ノート操作」の開閉領域へ集約し、描画・選択・Snap・追従・ズームを優先する。Escapeで閉じ、起点へフォーカスを戻す。 |
| ピアノロール | グループ内のボタンを潰さず、必要なときにグループ単位で折り返す。重複していたタイトルは視覚上省き、見出しは支援技術に残す。Snapの刻み選択は、無効時も同じ位置に置く。 |
| 読み込み（常設フッター） | 広い横バーを16 pxの円形に変更する。イベント未受信時は回転し、確定後は同じ円の時計回りの充填で進捗を示す。ファイル名、処理段階、キャンセルは近くに置く。 |
| AI・コマンド反映待ち | 共通の小さい円形表示を使う。動く面積を限定し、作業中のタイムラインから注意を奪いにくくする。 |
| 書き出し | 進捗を集中して確認するダイアログでは横バーを維持する。未確定の時も横バーの形を保ち、完了後は結果テキストに場所を譲る。 |
| 色と動き | 非選択のアイコンは単色にする。再生中・録音中の強い発光は除去する。選択色に加えてaria-pressedを付ける。Reduced Motion（視覚効果の低減）時は進捗を静止表示し、意味と確定値は残す。 |

これは表示の改善であり、音声エンジン、CommandBus、権限、保存schemaは変更していない。

## 依存と配布

`lucide-react` 1.45.0を固定で追加した。WebViewと他プラットフォームで同じベクターを描画するために採用した。
UIの`Icon`コンポーネントに名前と線幅を集約し、使用するアイコンだけを静的importする。
RT・Rust・ネットワーク処理には依存を持ち込まない。

[Lucide公式](https://lucide.dev/guide/react)は、静的importによるtree shakingを説明している。
[ライセンス](https://lucide.dev/license)はISC。一部のFeather由来アイコンはMIT。
配布に含める全文を `apps/desktop/public/third-party-notices/lucide.txt` に保存した。
追加前のJSは517.94 kB（gzip 151.16 kB）、追加後は約529.6 kB（gzip約155.0 kB）。
これはビルド出力サイズの比較であり、実行速度のベンチマークではない。

## 検証

- `npm ci`、`npm run build`、`npm test`: 成功。32ファイル、217テスト。
- `npm run test:ui -- symbols-progress.spec.ts session-feedback.spec.ts partner-flow.spec.ts audit-regressions.spec.ts`: 9テスト成功。
- 新規の判定: アイコンの意味と操作名、Snapの押下状態、ノート操作のEscapeとフォーカス復帰、ツールボタンの非重複、円形の未確定→50%で寸法とキャンセル位置が同一であること、Reduced Motionで回転が停止すること。
- 既存の判定: 読み込み・書き出し・保存・録音・エラーの位置が安定していること、AI会話の往復、狭い画面でピアノ領域が維持されること。
- 既存のリサイズテストは、Reactのdock再配置が落ち着くまで、同じ「編集領域100px超」の条件をpollする形にした。閾値は緩和していない。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace`: 成功。

ブラウザ検証は、実際のReact UI、決定的なIPCフィクスチャ、Chromium（ソフトウェアWebGL）で行った。
未検証の範囲: 実AI推論、実機録音、ネイティブWKWebView、VoiceOver。Actionsは未実行（GitHubへ未プッシュ）。
既存のViteチャンクサイズ・動的import警告は残る。

## スクリーンショット（ローカル生成物）

- `artifacts/ux-symbols/piano-tools.png`: 1440×900、絵文字のないツール群。
- `artifacts/ux-symbols/import-ring.png`: 1440×900、下部の確定進捗リング。
- `artifacts/ux-session/export-working.png`: 書き出しは横バーのまま。

スクリーンショットは、ピアノロールの重なりを修正した後の画面を目視で確認して取得した。
