# Scanner fixtureの入力・終了競合

PR #20のCI run 37094176505ではengineの先行ゲートとworkspace内のengineテストが
成功し、`complete_json_survives_post_response_nonzero_exit_but_malformed_output_does_not`
が`Io(BrokenPipe)`で失敗した。scannerの6テスト中5件は成功。

偽scannerがstdinの要求を読まずに応答して終了し、親の要求writeと競合していた。
実scannerは要求を読んでから処理するため、共通fixtureにも入力を消費する手順を追加した。
Unixは`cat`でEOFまで読み、Windowsの短いテスト要求は`set /p`で読む。
crash fixtureも同じ手順を使い、要求送信中ではなく処理開始後に終了する。

完全なJSONとnonzero exitの救済、部分JSONの拒否、stderr分離、期限と出力量の
既存assertは維持する。製品scannerのエラー処理やタイムアウトの緩和はない。
CIでscanner IPCをworkspace全体のビルド前にも実行し、同種の失敗を先に検出する。

Windowsローカルのscannerテスト・float-plugin全体・fmt/strict Clippyと、
修正後のLinux CI結果はPR #20の検証欄を参照。
