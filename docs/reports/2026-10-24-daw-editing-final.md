# Float DAW：トラック操作・プラグイン状態・SENDの修正

## 変更内容

- トラックをShiftで範囲選択し、⌘／Ctrlで選択へ追加・除外できる。ArrangementとMixerで選択を共有し、フォーカスは選択集合から分離する。
- 選択した複数トラックへ、FX挿入・ミュート・ソロを一つのBatchで適用する。各FXのinstance IDは独立する。楽器の追加・置換はフォーカスしたトラックを対象とする。
- トラックの並べ替えを専用ハンドルから開始する。DAW操作面のブラウザー文字選択を抑え、名前や数値の入力欄では文字選択を維持する。
- トラックをメニュー、Mixerのボタン、⌘／Ctrl+Dから複製する。クリップ選択中の同ショートカットは従来のクリップ複製を優先する。プラグイン設定、クリップ、オートメーション、SENDを引き継ぎ、編集用IDを再発行する。複数本の複製も一回のUndo／Redoで戻す。
- プラグイン並べ替え時にCLAPの未保存stateを保持する。楽器の置換・FX削除では対象のinstanceだけを削除し、残すFXの設定、ID、bypass、media、automationを保持する。
- SENDを既存バスへ追加し、バスがない場合は「バスを作って送信」でバスとSENDを同時に作成する。重複による既存設定の上書き、IDに含まれるコロンの誤分割、循環、失敗の見落としを修正した。
- MixerのSENDは拡大ダイアログから編集する。gain、pre／post、on／off、削除、プラグイン入出力を操作できる。Inspectorの直接編集も維持する。

## 関連する不具合の修正

CLAPパラメーター編集のUndo／Redoと、変更直後の保存を修正した。実callbackが確定値を消費する前の保存では、古いvendor blobで新しいoverrideを消さず、既存blobと確定値を保存してcaptureの不完全状態を通知する。callback消費後は完全なstateを取得する。

ブラウザー接続では、複製RPCの引数形式を統一し、旧形式も互換受理する。破壊的操作の確認を元のBatchとrevisionに束縛し、キャンセル時の成功通知と無関係なUndoを抑止する。テンポ・automation操作へのrevision引き渡しと、ガイド付きテンプレートの連続操作も回帰テストへ追加した。

## 検証結果

| 検証 | 結果 |
| --- | --- |
| frontend全体 | Vitest 1,074件、Node 24件成功 |
| TypeScript／production build | 成功 |
| Rust workspace全体 | 成功 |
| Rust fmt／workspace全target Clippy | 成功 |
| 実self-CLAP state／Undo／保存回帰 | 29件成功 |
| automation契約 | 16件成功。追加remote契約はworkspaceテストにも含む |
| Miri smoke | 成功 |
| training pytest | 11件成功、1件skipped |
| 実React＋実backend受け入れ | 35件PASS、RED 0件、別途実機確認3項目 |
| 実backend承認ライフサイクル | 8件成功 |
| 実Appのキャンセル／revision受け入れ | 6件成功 |
| mock Chromium | track 4件、SEND 6件成功 |
| 最終独立レビュー | 承認、残存指摘0件 |

実backend受け入れでは、複数選択、一括操作、複製の独立編集、単一Undo／Redo、SEND編集、楽器置換・FX削除後の状態保持、保存・終了・再起動を確認した。1280×800と1920×1200でSENDの配置、操作部品のhit-test、フォーカスも確認した。

Rust全体ゲートは`tmp/daw-integration/generation-3/`、最終frontendと実backend検証は`tmp/daw-integration/final/verification.json`に記録した。最後のfrontend限定修正以外の製品・Rustテスト内容が全体ゲート実行時と一致することをハッシュで確認し、最終検証の前後でもソースが一致した。受け入れrunnerの終了値1は実機確認3項目を含む判定であり、35件の成功とRED 0件を結果JSONから照合した。

## ビルドと作業場所

- ブランチ：`fix/daw-editing-integration-20261024`
- Mac Studioのworktree：`/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024`
- standalone binary：同worktreeの`target/debug/float-desktop`
- frontendを埋め込むビルド：`cargo build --locked -p float-desktop --features custom-protocol --bins`

standalone binaryは専用設定と空プロジェクトでheadless起動し、state取得・正常終了・discovery撤去まで確認した。e2e featureは使用していない。元の作業ツリー、利用者の制作プロジェクト、インストール済みアプリはそのまま保持する。成果はローカルブランチへ保存し、push・mainへのマージ・アプリの置き換えは別操作とする。

## 利用条件と追加確認

- CLAPなどstate取得を要する構造編集・複製は停止中に行う。通常のmix／パラメーター編集は再生中も検証した。
- 同一source／destinationのSENDは一件とする。ポート別に複数SENDを作る拡張は対象外である。
- 実機確認：native WKWebView、実オーディオ機器での試聴、市販multibusプラグインのsidechainポート。
- GitHub Actions：push前のため実行対象外。
