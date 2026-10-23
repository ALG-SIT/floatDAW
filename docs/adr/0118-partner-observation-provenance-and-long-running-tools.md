# ADR-0118: Partnerの長時間処理と観測根拠を分離する

- 日付: 2026-10-23
- 状態: 採用（ローカル実装・検証。vendor実機・remote CIは別ゲート）
- 関連: [共通Agent API](0109-shared-production-skills-api.md)、[Partner harness](0110-partner-harness.md)、[外部ACP](0115-external-acp-partners.md)、[制作記録](0116-agent-production-library-and-traces.md)

## 背景

バックエンドで解析が成功しても、外部Agentのidle timeoutで結果が届かない場合がある。利用制限を認証失敗と表示すると誤った復帰操作へ誘導する。外部プラグインのmetadata defaultは復元されたopaque stateの現在値ではない。また、測定値だけを活動表示すると、古いrevision・一部分・分離したtrack/clipの結果を全曲mixの根拠と取り違える。常駐Skillを増やすと文脈圧縮が早まり、直前の成功応答まで消える。

## 決定

### 長時間MCP処理

progress tokenがある呼出しだけ、10秒間隔で標準`notifications/progress`を送る。最終結果は既存の一度だけ実行したworkerから一度だけ返す。通知失敗後も処理を再実行しない。通知送信futureが完了しなくてもworker結果を返せるよう並行待機する。tokenなしの呼出しは不要な通知を送らない。進捗は処理件数や完了率を捏造しない。

これは同一接続上の待機改善であり、切断・プロセス再起動後のdurable job/result回収ではない。

### ACPエラーと復帰

安全な構造化indicatorを根拠に利用制限、認証、一時的接続、その他を区別する。通常の`usage_update`やwindow名だけで上限到達としない。リセット時刻を過ぎた情報、別session、以前のprompt attemptの情報を新しいエラーへ流用しない。絶対リセット時刻と相対`retry_after`秒数を区別する。任意のプロバイダ本文・パス・認証情報を表示せず、固定の安全な説明へ写像する。利用制限時に再ログインを勧めず、自動課金fallbackを加えない。

### AUの値の観測

共有Agent操作`get_plugin_editor_state`へ既定falseの`read_live_values`を追加する。trueかつAUの場合だけ、既存childへ非RTで最大128件を順次読み取る。最初の読取失敗後は残りのlive読取を打ち切る。開始・終了のproject revisionとgraph generationを照合し、観測中に変われば拒否する。

Agent向けの外部parameterは、読めた値を`value_source: live`、明示的な保存指定を`project_override`、それ以外を`unobserved`・`value: null`として返す。metadataの`default_value`は実値としない。呼出し元はnullableな値と出典を扱う必要がある。既存GUIの数値投影は変更しない。`live_values_atomic: false`のとおり複数値の同時性を保証せず、発音やベンダー画面の検証も代替しない。

### 測定の証拠と制作再開

Backend活動投影、TypeScript allowlist、React表示で、測定revisionと現在のobserved revisionを分ける。範囲、曲末、fidelity、truncation、clipping区間数に加え、`project_mix`／`isolated_track`／`isolated_clip`の閉じた`render_scope`を保持する。自由なscope文字列、警告全文、PCM、出力パスを複製しない。

`measurement_revision`は活動用の名前であり、実際の測定API応答ではその応答の`revision`／`source_revision`を使う。全曲の時間範囲を覆うことと、全体mixであること、fidelityが十分なこと、最終書出しが検証済みであることは別の条件である。現在のexport statusが返していないjob IDや出力revisionを作らない。

制作Skillsは既存production sessionのplan/records/evidenceで完了・未完了・次操作・実ID・revisionを記録する。計画件数や`end_turn`、`settled`を完成の証拠にしない。常駐rootは簡潔に保ち、各stageの詳細は必要時に読む。soft圧縮では最新assistant tool-call以降の応答群を保持し、次のmodel requestに一度は見せる。次turnでは古い観測として通常圧縮できる。hard input limit、error/baseline保護、call/result pairing、元の観測の再読機能は維持する。

## 採用しない案・制約

- idle timeoutだけを延ばす案、通知送信完了を待ってから結果を返す案は採用しない。
- metadata defaultを復元値とみなす案、全parameterをRTから読む案、複数live読取をatomicと呼ぶ案は採用しない。
- 全観測を無期限保持する案、context上限や既存テストを緩める案は採用しない。
- project永続schema、CommandBusの編集経路、権限・明示承認、RT処理は変更しない。
- Ozoneの実機確認、切断後のdurable結果復旧、最終WAVとproject revisionの厳密な対応づけは別途必要。

検証条件・実測値は[開発報告](../reports/2026-10-23-partner-history-reliability-fixes.md)を参照。
