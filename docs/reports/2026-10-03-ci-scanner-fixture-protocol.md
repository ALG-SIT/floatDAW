# Scanner fixture の入力と終了の競合

PR #20 の CI run 37094176505 では、engine の先行ゲートと workspace 内の engine テストは成功した。一方、`complete_json_survives_post_response_nonzero_exit_but_malformed_output_does_not` が `Io(BrokenPipe)` で失敗した。scanner の 6 テストのうち 5 件は成功した。

偽の scanner が stdin の要求を読まずに応答して終了し、親の要求の write と競合していた。実際の scanner は要求を読んでから処理するため、共通の fixture にも入力を消費する手順を追加した。Unix では `cat` で EOF まで読み、Windows の短いテスト要求は `set /p` で読む。crash fixture も同じ手順を使い、要求の送信中ではなく、処理を開始した後に終了するようにした。

完全な JSON と nonzero exit の救済、部分的な JSON の拒否、stderr の分離、期限と出力量の既存の assert は維持する。製品の scanner のエラー処理やタイムアウトは緩和していない。CI では、scanner IPC を workspace 全体のビルド前にも実行し、同種の失敗を先に検出する。

Windows ローカルでの scanner テスト、float-plugin 全体、fmt と strict の Clippy の結果と、修正後の Linux CI の結果は、PR #20 の検証欄を参照。
