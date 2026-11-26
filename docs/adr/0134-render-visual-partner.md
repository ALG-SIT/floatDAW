# ADR-0134: オフラインレンダーからPartner用の画像を作る

- 状態: 採用
- 日付: 2026-11-27

## 画像と測定値

共有Agent APIの`render_visual`は、コミット済みプロジェクトの同じスナップショットからPNGと数値の要約を作る。編集とファイルの書き出しは行わない。内蔵PartnerとACPは`analyze_audio`と同じ読み取り権限で呼び出す。内蔵PartnerのDraftモードでは、コミット前の内容と混同しないよう対象外とする。

- `stems`は最大12トラックの単独レンダーを最大960×688ピクセルに並べる。左右チャンネルの最小値と最大値を描き、全レーンで振幅の縮尺を揃える。トラック番号とASCII名の先頭、小節番号は、内蔵の3×5ビットマップ文字で描く。`lanes`に番号と名前、`bars`に表示する小節番号と座標、`start_bar`に開始位置が属する小節を載せる。小節線は灰色、セクションマーカーは琥珀色、リージョン境界はレーン内の短い太線で描き、リージョンの内外は背景色を変える。
- `spectrogram`はミックスまたは指定トラックの周波数分布を最大960×480ピクセルに描く。8,192フレームのHann窓と`float-dsp`のFFTを使い、左右別々のパワーを平均する。対数の周波数軸に100 Hz、1 kHz、10 kHzのうち範囲内の目盛りを描く。−80〜+6 dBFSを、Magmaから採った16色の補間で表す。[19]
- `range`を省略すると、`track_id`を指定しても時間軸は曲全体とする。長い区間は横幅を増やさず、1ピクセルあたりのフレーム数を増やす。プリロールを含め1レーン2,400万フレーム、合計2億1,000万フレーム・レーンを上限とする。上限を超えると1レーンで処理できる末尾までに範囲を絞り、次にプロジェクト順でレーンを減らす。`summary`に指定範囲、出力範囲、処理開始位置、実際の処理量、除いたトラックID、縮尺を返す。
- 抜粋は開始前の最大2秒を処理し、出力には含めない。曲頭より後に処理を始めたときは`fidelity`に`bounded_preroll`を付ける。長い余韻や状態を持つプラグインは、曲頭からのレンダーと一致しない場合がある。ステムは独立した単独レンダーを最大2レーンずつ処理する。各レーンはPNG用の画素に変換してからPCMを解放し、画像にはプロジェクト順に並べる。同時に鳴らしたトラックの出力を取り分ける方法は、サイドチェインや非線形のマスター処理を含む単独レンダーとは信号が異なるため採らない。

ステムを描くとき、センドもグループバスもなく、対象外のトラックがすべてインサートのない音源トラックなら、対象トラックとMasterだけをレンダーする。ほかの場合は全グラフを使う。ソロで消音されたトラックでも、インサートの遅延がMasterの入力タイミングを変えることがあるためである。

内蔵Partnerの停止、ACPの停止・切断・終了は、その依頼の画像レンダーを取り消す。レーンの割り当て、プラグイン子プロセスの待機、128フレームの処理ブロック、画像の列の境目で停止を確認する。解析枠は担当ワーカーが終了してから解放する。ACPの接続ロックは、読み取り用の依頼情報を取得した時点で解放する。公開APIでは、従来どおり一回の呼び出しで画像と要約を返す。

共有APIはPNGを`image.mime_type`と標準Base64文字列の`image.data`で返す。`summary`には同じレンダーの測定元revision、対象、各レーンのfidelity・peak・RMSを載せる。PNGは全体像をつかむ目安として使う。

## 内蔵Partnerとモデル判定

選択したモデルの画像対応と枚数上限は、その依頼で初めて画像ができたときに決める。添付する画像だけを1枚あたり2,048トークンと見積もり、1回の利用者依頼を通じて最大3枚、PNGの合計2 MiBとする。1回の生成要求で送れる枚数がモデルごとに不明な場合は最初の1枚を添付する。残りの結果には画像を省いたことを記し、数値の要約を残す。添付画像は次の生成要求に一度だけ載せる。追加のユーザー設定は設けない。

| 経路 | 送信形式と対応判定 |
| --- | --- |
| ChatGPTプラン | 対応モデルに限り、全`function_call_output`の後にユーザーメッセージの`input_image`としてBase64データURLを送る。[1][2][3] プランの公式例とCodex公式カタログで確認したIDを対応表に含める。`gpt-6.2-sol`はモデルの画像入力仕様でも確認できる。[4][5][17] |
| OpenAI | Chat Completionsの連続する`tool`メッセージの後に、ユーザーメッセージの`image_url`としてBase64データURLを送る。[1][2] |
| OpenRouter | OpenAIと同じChat Completions形式を使う。接続先は公式エンドポイントに限り、モデル一覧の`architecture.input_modalities`に`image`があるモデルを許可する。上限は提供元・モデル別のため1枚とする。[6][7][16] |
| Anthropic | 公式Models APIの一覧と個別モデル情報の`capabilities.image_input.supported`を用いる。[9][18] `true`の場合だけ、各`tool_result.content`にテキストとBase64の`image`ブロックを入れる。[8][10] |
| Gemini | 対応表にあるGemini 3系では、各`functionResponse.parts[].inlineData`に画像を入れる。`displayName`を同じ応答の`response`内の`$ref`で参照する。並列ツール呼び出しでも画像を対応する応答内に置く。Gemini 2.5には数値だけを返す。[11][12] |
| Ollama | `/api/show`の`capabilities`に`vision`があるモデルに限り、直後のユーザーメッセージにBase64の`images`を置く。複数画像を拒否するモデルがあるため1枚とする。[13][14][15] |
| LM Studio・その他の互換接続 | テキストの要約を返す。任意の接続先や照会に失敗したモデルの画像対応は推定しない。 |

## MCPとトレース

ACPとstdio MCPはPNGをMCPの`image` contentとして返し、構造化結果には要約だけを残す。ACPは`summary.revision`を保持し、応答時の`observed_revision`が進んでいれば`state_changed_since_commit`を付ける。内蔵PartnerとACPは画像をトレースに渡す前に分離する。画像付きリクエストが失敗した場合は、許可したChatGPTプランのエラー分類やHTTPステータス、接続・認証エラーの定型文だけを伝え、画像を含み得るプロバイダ本文は伝えない。保存形式と編集権限は変更しない。

## Sources

[1] https://developers.openai.com/api/docs/guides/images-vision.md
[2] https://developers.openai.com/api/docs/guides/function-calling
[3] https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations.md
[4] https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference.md
[5] https://developers.openai.com/api/docs/models/gpt-6.2-sol.md
[6] https://openrouter.ai/docs/api/api-reference/chat/send-chat-completion-request.md
[7] https://openrouter.ai/api/v1/models
[8] https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls.md
[9] https://platform.claude.com/docs/en/api/models/list.md
[10] https://platform.claude.com/docs/en/build-with-claude/vision.md
[11] https://aistudio.google.com/api-reference/generate-content
[12] https://ai.google.dev/gemini-api/docs/function-calling
[13] https://docs.ollama.com/capabilities/vision.md
[14] https://docs.ollama.com/api-reference/show-model-details.md
[15] https://raw.githubusercontent.com/ollama/ollama/main/server/prompt.go
[16] https://openrouter.ai/docs/guides/overview/multimodal/image-understanding.md
[17] https://raw.githubusercontent.com/openai/codex/main/codex-rs/models-manager/models.json
[18] https://platform.claude.com/docs/en/api/models/retrieve.md
[19] https://raw.githubusercontent.com/BIDS/colormap/master/colormaps.py
