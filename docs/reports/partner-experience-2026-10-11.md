# Partnerの進捗、入力、配置、編集演出の検証

## 変更と確認範囲

Partnerを右側の専用列へ組み込み、編集画面に重ならない配置にした。会話だけをスクロールし、入力欄を下部に固定する。計画、判断要約、現在の操作、中断ボタンは、返答の送信中も表示する。ルーティングの詳細と生成ステージは会話から取り除く。

日本語IMEの確定キーはcomposition状態、キーコード229、composition終了直後の時間で判定する。ChromiumではSafariと同じ順序でcompositionendとEnterを送るケースを再現した。ネイティブWKWebViewと実際の日本語IMEによる操作は確認範囲に含めない。

AI編集の演出は、投影されたrevisionと連続する履歴の差分を使う。リージョンとミックス対象トラックの光の波、ノートの跳ね返りを表示し、既存ノート、手編集、初回読み込み、Undo、Redoには出さない。効果音は短く少数に限り、再生・録音、非表示、オフへの切り替えで停止する。DAWの音声出力とは独立している。

## 実モデルでの確認

ローカルモデルを優先し、LM Studioの`qwen3.6-35b-a3b-splash`で検証した。Geminiは`gemini-3.8-flash`を使った。モデルに渡したプロジェクトは同梱デモの複製で、元のプロジェクトは維持した。

表1に、モデルで意図を判定する構成の`ai_partner_accept.py`の結果を示す。成功した変更はDraftへまとめ、取り消し後に元の状態へ戻した。

| モデル | ケース | 結果 |
| --- | --- | --- |
| Qwen | P04_gain_change | Trumpetを9 dBから7 dBへ変更し、他の設定を維持 |
| Qwen | P06_four_bar_midi_track | 編集として分類し、配置する区間の確認で停止。変更なし |
| Gemini | P04_gain_change | Trumpetを9 dBから7 dBへ変更し、他の設定を維持 |
| Gemini | P06_four_bar_midi_track | FloatSynthのMIDIトラックを1本、13ノート、3.75小節で作成 |

成功した3件では品質条件、プロジェクトの整合性、元ファイルの維持を満たした。QwenのMIDI作成は、配置を明示した追加検証でも音源検索の反復で停止した。モデルによる実行の安定性にはこの制約が残る。手順と操作記録は[ハーネスの検証](partner-harness-2026-10-11.md)にまとめた。

Qwenへ「この曲のミックスを調整したい。音量バランスを整えてください」と依頼した直接編集では、revisionが37から52へ進み、14トラックのゲインまたはパンが変わった。クリップとノートは維持した。全曲のトゥルーピークは−1.2 dBTPで、変更をUndo1回で戻せる記録が残った。実行時間は287.26秒だった。この結果は操作と信号の確認であり、音楽的な好みの評価は含まない。

この実行では、明示的に求めた計画をQwenが省いた。ハーネスへ計画を先に記録する条件を追加した。条件は編集前の計画を求めた依頼だけに適用し、説明の質問や単純な音量変更は従来どおり実行する。計画がない変更呼び出しは実行せずに結果を返す。再試行のテストでは、計画登録後に一度だけ編集した。

改善後のQwenで同じ依頼を再実行した。計画のイベントが3回届き、11トラックのゲインまたはパンが変わった。revisionは37から52へ進み、実行時間は288.46秒だった。クリップ、ノート、音色、エフェクト、センドは維持した。実際に`undo`を1回実行し、全トラックが編集前と一致した。

## 再現手順

```bash
python3 -B scripts/ai_partner_accept.py \
  --project tmp/demo0102/song1.floatproj \
  --provider lm_studio --model qwen3.6-35b-a3b-splash --no-jev \
  --prompt-id P04_gain_change --prompt-id P06_four_bar_midi_track \
  --prompt-id P10_cancel_retry --timeout 600 \
  --max-output-tokens 2048 --max-iterations 24 \
  --output tmp/partner-magic-ux/qwen-accept.jsonl
```

Geminiは同じスクリプトのproviderとmodelを変え、P04とP06を実行する。APIキーは環境変数で渡す。出力や引数へキーを含めない。

直接ミックスは`floatctl launch --project P --no-audio --http-port 0`で起動した複製へ`chat_ai`を送り、`query_state`の前後と`events`を比較した。プロバイダはLM Studio、モデルは上表のQwen、タイムアウトは600秒とした。テスト後は`shutdown`で終了した。

## 自動チェック

- `npm ci`、`npm run build`、`npm test`が成功した。Vitestは72ファイル・686件、sidecarは11件が成功した。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`が成功した。ONNX fixtureには`training_venv`を使った。
- `scripts/agent_accept.sh --work tmp/partner-magic-ux/agent --keep`が成功した。音声は48 kHz、48,384フレーム、peak 0.5、discontinuities 0だった。
- ChromiumのUI全体72件と、Partnerの待機、長文、失敗と再試行、計画、IME、候補カード、サイドバーの専用チェックが成功した。960×800、1280×800、1920×1200で編集画面とサイドバーの境界を測り、重なりがないことを確認した。
- 保存したサイドバー幅600 pxを960 pxのウィンドウで432 pxへ制限し、編集領域520 pxを確保した。再び広げると600 pxへ戻り、閉じて開く操作でも重ならない。履歴32件と解析36トラックの末尾へスクロールできる。
- 960 pxの画面でcommand paletteからライブラリを開くと、非表示になる右側パネルと区切りの幅を解放する。Partnerを開き直すと専用列へ戻る。
- 計画更新で判断要約を省略すると前の要約を消す。通常の進捗通知は要約があれば置き換え、省略時は維持する。
- 履歴の古い部分が省略された連続するAI編集と、エフェクト追加・パラメーター編集でも対象トラックを演出する。連続しない履歴では出さない。
- ノートの音量・音高・位置・長さの変更は新規到着として扱わない。固定IDがないため、既存ノートをすべて維持した追加だけに確認音を付ける。Undo・Redoでは現在のrevisionを演出の起点とし、履歴IDの最大値を保持して再演出を防ぐ。
- 演出の描画チェックでは、AIが追加したノートとリージョンだけに演出が付くこと、終了後に消えること、動きを減らす設定で新しいAI編集にもアニメーションが付かないことを確認した。

図1に、チャットの進捗と下部に固定した入力欄を示す。画面はChromiumの固定テストデータで描画した。

![図1　Partnerの進捗と入力欄](../images/partner/docked-progress.png)

設計と調査資料は[AI Partnerの制作体験とハーネス](../design/0111_partner_experience.md)にまとめた。

## モデルによる意図判定

依頼の意図はJevまたは選択中のLLMが会話履歴から判断する。編集・相談、直接反映・Draft、作業種別、編集前の計画、音声分析、返答の言語、好みの候補、新規トラック・クリップの要否を構造化して受け取る。キーワード表、文型、引用・否定の文章処理、相対ゲインの自然文からの直接実行を削除した。

`cargo test -p float-desktop --test partner_model_routing_live -- --ignored --nocapture`で、実際のLM Studio QwenとGeminiを検証した。モデルは`qwen3.6-35b-a3b-splash`と`gemini-3.8-flash`である。Geminiは`FLOAT_ROUTE_LIVE_PROVIDER=gemini`を指定し、同じテスト実行ファイルを使う。認証情報は既存のSecretManagerから取得し、ログへ出さない。

各モデルで次の7件が成功した。

- 日本語のミックス調整：編集
- 英語の操作前の相談：読み取り回答
- スペイン語のミックス調整：編集
- フランス語の説明依頼：読み取り回答
- 日本語の未反映の変更案：Draft
- 計画の提示を条件にした編集：計画を必須にする
- 会話履歴の継続する計画指示：後の編集にも適用する

7件の合計はQwen 48.63秒、Gemini 36.90秒だった。Qwenの最初の分類は37.70秒、その後の分類は1.62〜2.31秒だった。これは分類だけの計測で、プロジェクト編集の時間を含まない。分類に失敗した場合は質問へ切り替え、文章ルールで再判定しない。

バックエンドの品質ゲートは[ハーネスの検証](partner-harness-2026-10-11.md)に記録する。フロントエンドのproduction build、686件のテスト、sidecarの11件、ChromiumのUI操作73件が成功した。

分類が失敗した時の案内は、会話の長さ・入力の欠落・接続失敗の構造化された理由とUI言語に合わせる。成功応答はそのまま表示する。日本語設定で英語のfallback本文を受け取るブラウザー回帰を含め、Chromium全73件が成功した。
