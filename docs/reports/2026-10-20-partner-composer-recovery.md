# Partnerの入力欄と再接続

## 原因と修正

ACPの入力欄は、モデルとすべての設定を縦に並べていた。詳細設定を歯車メニューへまとめ、通常の入力欄を依頼文・モデル・送信ボタンの2段にした。依頼文は内容に応じて伸び、132pxで止まる。送信後や短い文へ戻したときは高さも戻る。

入力欄の無効化条件に接続状態とbusyを含めていたため、処理中も切断後も次の依頼を書けなかった。入力と送信の可否を分け、下書きは常に編集できるようにした。送信には認証済みの接続と処理の終了が必要である。下書きは自動送信しない。

切断時は再接続ボタンを表示する。以前の接続の終了を試みた後で接続を作り直し、接続先が対応するloadまたはresumeで直前の会話へ戻る。古い接続がバックエンドに残っていなくても再接続を進める。loadは接続先からの再送、resumeはアプリ内の会話を使い、履歴を重ねて表示しない。pollの失敗でも送信を止め、再接続を案内する。

`session/prompt`だけに残っていた30分のタイムアウトも外す。制作依頼は実際の終了応答を待ち、停止操作と接続終了で中断する。初期化・制御RPCの時間制限は維持する。テスト専用のTokio仮想時計で2時間進め、応答待ちが継続し、その後の実際の応答で完了することを確かめる。既存の停止テストで待機の解除も確認する。

詳細設定の変更もモデル変更・送信と同じbusy境界で直列化する。メニューはEscapeと外側へのフォーカス移動で閉じる。

## 制作履歴から分かったこと

ローカルのCodex制作記録3件を読み、開発に関係する結果を表1へまとめた。個別の曲名、依頼文、制作意図、プロジェクトデータは転記しない。

表1　制作記録で確認した動作

| 対象 | 結果と改善 |
| --- | --- |
| ツール実行数 | 119回、172回、178回を記録していた。 |
| 終了結果 | 178回の記録は386,329msで`end_turn`を返した。他の2件は4 MiB上限で末尾が欠け、終了結果を取得できなかった。 |
| 音符入力 | 小数のvelocity、空のnotes、数値文字列の誤りをvalidationが拒否した。音符の検証条件は維持する。 |
| Masterへの操作 | Master未作成時の操作とMasterのトラックプリセット保存を拒否した。既存のエラーは必要な対応を返している。 |
| 音声解析 | validationエラーを記録していた。解析の成功として扱わない。 |
| 記録容量 | 1件の上限を4 MiBから32 MiB、全体を64 MiBから512 MiBへ増やす。終了結果のために32 KiBを確保し、通常イベントを打ち切った後も`settling`と`run_end`を記録する。秘匿処理と32 MiB上限を適用する。 |

ログの容量上限とACPの接続終了は別の処理である。容量上限だけでは、画面に出た切断やタイムアウトの原因を説明できない。終了結果を残す修正により、次の実行では終了理由を追跡できる。

## 検証

- `npm ci`
- `npm run build`
- `npm test`: Vitest 884件、sidecar 19件成功。
- `cargo test -p float-desktop agent_trace::tests -- --nocapture`: 8件成功。
- `cargo test -p float-desktop acp::tests`: 14件成功。
- `cargo fmt --all -- --check`: 成功。
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace`: 1,768件成功、19件ignored。
- GitHub Actions: 未実行（未push）。
- `FLOAT_UI_TEST_PORT=1439 npm exec -- playwright test partner-acp-recovery.spec.ts`: Chromiumで成功。
- `partner-flow.spec.ts`: 既存の会話・レイアウト検証9件成功。

ChromiumのIPC fixtureで、設定4項目を折りたたんだ入力欄が150px未満に収まること、長文の高さが132px以下になること、短い文に戻すと2行へ縮むこと、処理中の下書き、切断、再接続、会話の復元、2回目の送信、3回目の入力を確認した。設定メニューが狭いサイドパネルからはみ出さないことも確認した。

画像は`tmp/partner-recovery/acp-composer-compact.png`、`tmp/partner-recovery/acp-composer-recovered.png`、`tmp/partner-recovery/acp-settings.png`に出力する。fixtureで接続切れを再現し、クラウドへの制作依頼や実プロジェクトの編集は行わない。ネイティブWKWebViewと実サービスでの長時間実行は追加の確認対象である。

プロジェクトのCommand、schema、編集権限、RT処理への変更はない。会話表示、接続制御、ローカル診断ログを変更する。
