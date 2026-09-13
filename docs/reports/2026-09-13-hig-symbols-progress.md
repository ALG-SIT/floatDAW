# HIGに基づくシンボル・進捗表示の見直し

## 参照した一次資料

Apple公式ページの本文をDeveloper DocumentationのJSON経由でも読み、次の原則を適用した。

- [Icons](https://developer.apple.com/design/human-interface-guidelines/icons): 親しみのある意味、簡潔な形、寸法・線幅の一貫性、アクセシブルな名前。
- [Progress indicators](https://developer.apple.com/design/human-interface-guidelines/progress-indicators): 小さい領域の背景処理には円形、進捗が分かったら確定値を表示、処理の途中で円形とバーを切り替えない。
- [Buttons](https://developer.apple.com/design/human-interface-guidelines/buttons): 記号だけで伝わらない操作は短いラベルを使う。強調する操作の数を絞る。
- [Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility): 色だけで状態を伝えない。動きを減らす設定と、操作対象の名前を維持する。

ネイティブHIGの考え方を既存のReact DAWへ適用した変更であり、HIG全面準拠やVoiceOver実機認証を主張するものではない。

## 表示と操作の判断

| 場所 | 変更と理由 |
| --- | --- |
| 再生・停止・録音、Loop、メトロノーム、Snap | OSの絵文字フォントに依存しないベクターアイコン。形と線幅を統一。一般設定は歯車、メトロノームはメトロノームの形を使う。 |
| 開始案内、ブラウザ、検索、コマンドパレット | 行動に合うアイコンとラベルを組み合わせる。全操作にCommandキー記号を付ける表現を廃止。キーボードショートカットの⌘などは正しい記法なので残す。 |
| Humanize、Quantize、Legato、既定デバイス | サイコロ・Q・L・星を意味の直接伝わるテキストへ。選択後に使うノート処理は「ノート操作」の開閉領域へ集約し、描画・選択・Snap・追従・ズームを優先。Escapeで閉じて起点へフォーカスを戻す。 |
| ピアノロール | グループ内のボタンを潰さず、必要時にグループ単位で折り返す。重複していたタイトルを視覚上省き、見出しは支援技術に残す。Snapの刻み選択は無効時も同じ位置に置く。 |
| 読み込み（常設フッター） | 広い横バーを16pxの円形に変更。イベント未受信時は回転、確定後は同じ円の時計回りの充填。ファイル名・処理段階・キャンセルは近くに保持。 |
| AI・コマンド反映待ち | 共通の小さい円形表示。動く面積を限定し、作業中のタイムラインから注意を奪いにくくする。 |
| 書き出し | 集中して進捗を確認するダイアログでは横バーを維持。未確定時も横バーの形を維持し、完了後は結果テキストへ場所を譲る。 |
| 色と動き | 非選択のアイコンは単色。再生中・録音中の強い発光を除去。選択色に加えてaria-pressedを付ける。Reduced Motion時は進捗を静止表示し、意味と確定値は残す。 |

これは表示の改善であり、音声エンジン、CommandBus、権限、保存schemaを変更しない。

## 依存と配布

`lucide-react` 1.45.0を固定追加。WebViewと他プラットフォームで同じベクターを描画するために採用。
UIの`Icon`コンポーネントに名前と線幅を集約し、使用するアイコンだけを静的importする。
RT・Rust・ネットワーク処理に依存を持ち込まない。

[Lucide公式](https://lucide.dev/guide/react)は静的importのtree shakingを説明している。
[ライセンス](https://lucide.dev/license)はISC、一部のFeather由来アイコンはMIT。
配布に含める全文を `apps/desktop/public/third-party-notices/lucide.txt` に保存した。
追加前のJSは517.94 kB（gzip 151.16 kB）、追加後は約529.6 kB（gzip約155.0 kB）。
これはビルド出力サイズの比較で、実行速度のベンチマークではない。

## 検証

- `npm ci`、`npm run build`、`npm test`: 成功。32ファイル、217テスト。
- `npm run test:ui -- symbols-progress.spec.ts session-feedback.spec.ts partner-flow.spec.ts audit-regressions.spec.ts`: 9テスト成功。
- 新規判定: アイコンの意味と操作名、Snapの押下状態、ノート操作のEscapeとフォーカス復帰、ツールボタンの非重複、円形の未確定→50%で寸法とキャンセル位置が同一、Reduced Motionで回転停止。
- 既存判定: 読み込み・書き出し・保存・録音・エラーの位置安定、AI会話の往復、狭い画面のピアノ領域を維持。
- 既存のリサイズテストは、Reactのdock再配置が落ち着くまで同じ「編集領域100px超」の条件をpollする形にした。閾値の緩和はしていない。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace`: 成功。

ブラウザ検証は実React UI + 決定的IPC fixture + ChromiumソフトウェアWebGL。
実AI推論・実機録音・ネイティブWKWebView・VoiceOverは今回未検証。GitHubへpushしていないためActionsは未実行。
既存のViteチャンクサイズ・動的import警告は残る。

## 今回のスクリーンショット（ローカル生成物）

- `artifacts/ux-symbols/piano-tools.png`: 1440×900、絵文字のないツール群。
- `artifacts/ux-symbols/import-ring.png`: 1440×900、下部の確定進捗リング。
- `artifacts/ux-session/export-working.png`: 書き出しは横バーのまま。

画面を目視検査し、最初の版で発生していたピアノロールの重なりを修正してから再取得した。
