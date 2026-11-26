# ADR-0134: オフラインレンダーからPartner用の画像を作る

- 状態: 採用
- 日付: 2026-11-27

## 画像と測定値

共有Agent APIの`render_visual`は、コミット済みプロジェクトの同じスナップショットからPNGと数値の要約を作る。編集とファイルの書き出しは行わない。内蔵PartnerとACPは`analyze_audio`と同じ読み取り権限で呼び出す。内蔵PartnerのDraftモードでは、コミット前の内容と混同しないよう対象外とする。

- `stems`はオーディオ／MIDIトラックの単独レンダーを縦に並べる。波形は左右チャンネルの最小値と最大値を描き、全レーンで振幅の縮尺を揃える。小節線、セクションマーカー、クリップ境界は色で区別する。文字は描かず、トラック名とマーカー名を数値の要約に載せる。フォントを追加せず、headlessでも同じPNGを得られるようにするためである。
- `spectrogram`はミックスまたは指定トラックの周波数分布を描く。4,096フレームのHann窓と既存の`float-dsp`のFFTを使う。左右を別々にFFTし、パワーを平均するため、左右が逆相でも周波数成分は相殺されない。周波数軸は対数、色の範囲は−80〜0 dBFSである。
- 波形は最大960×672ピクセル、最大12トラックとする。スペクトログラムは最大480×240ピクセルとする。範囲は先頭から30秒までとし、既存のレンダーフレーム上限も適用する。`summary`に測定元revision、指定範囲と実際の範囲、対象、各レーンのfidelity・peak・RMS、縮尺、各上限による省略を返す。PNGは全体像をつかむ目安であり、数値の測定に代わるものではない。

## 内蔵Partnerとモデル判定

画像は`HarnessMessage::ToolResult`の任意フィールドに置き、次の生成要求に一度だけ載せる。その後の会話にはテキストの要約を残す。1回の利用者依頼で最大3枚、PNGの合計は2 MiBまでとし、文脈の見積もりには添付1枚につき2,048トークンを加える。対応不明のモデルや、上限に達した場合も数値の要約は送る。追加のユーザー設定は設けない。

| 経路 | 送信形式と対応判定 |
| --- | --- |
| ChatGPTプラン | Responsesのユーザーメッセージに`input_image`とBase64データURLを入れる。すべての`function_call_output`を先に返す。形式は[OpenAI Images and vision](https://developers.openai.com/api/docs/guides/images-vision)を参照する。ChatGPTプランの実アカウントでは別途確認する。 |
| OpenAI・OpenRouter | Chat Completionsのユーザーメッセージに`image_url`とBase64データURLを入れ、連続する`tool`メッセージの直後に置く。形式は[OpenAI Chat Completions](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create)を参照する。OpenRouterは登録先が`https://openrouter.ai/api/v1`のときに限り、[モデル一覧API](https://openrouter.ai/api/v1/models)の`architecture.input_modalities`に`image`があるモデルを許可する。 |
| Anthropic | `tool_result.content`にテキストとBase64の`image`ブロックを入れる。[Messages API](https://platform.claude.com/docs/en/api/messages/create.md)の`ToolResultBlockParam`と[Visionのモデル一覧](https://platform.claude.com/docs/en/build-with-claude/vision.md)を参照する。 |
| Gemini | ユーザー側の`parts`にすべての`functionResponse`を置き、その後に`inlineData`を置く。[画像入力ガイド](https://aistudio.google.com/docs/image-understanding)と[REST APIの型定義](https://generativelanguage.googleapis.com/$discovery/rest?version=v1beta)の`Part`と`Blob`を参照する。 |
| Ollama | `/api/chat`のユーザーメッセージにBase64の`images`を置く。[Vision](https://docs.ollama.com/capabilities/vision.md)と[Show model details](https://docs.ollama.com/api-reference/show-model-details.md)を参照する。選んだモデルの`/api/show`が`capabilities: ["vision", ...]`を返した場合に送る。 |
| LM Studio・その他の互換接続 | テキストの要約を返す。現行の[LM Studio Responsesアダプターの参照先](https://lmstudio.ai/docs/developer/openai-compat/responses.md)からはツールと画像を同じターンに送れる範囲を確認できない。任意の互換接続では同名モデルの対応を推定しない。 |

モデル一覧が画像入力の可否を返さない接続では、公式資料で確認したIDだけを対応表に入れる。OpenAIとChatGPTプランは[GPT-4o](https://developers.openai.com/api/docs/models/gpt-4o)、[GPT-5](https://developers.openai.com/api/docs/models/gpt-5)、[GPT-5.4](https://developers.openai.com/api/docs/models/gpt-5.4)、[GPT-5.5](https://developers.openai.com/api/docs/models/gpt-5.5)を使う。AnthropicはVisionの一覧から`claude-sonnet-4-6`と`claude-opus-4-6`を使う。Geminiは[2.5 Flash](https://aistudio.google.com/docs/models/gemini-2.5-flash)、[3 Flash Preview](https://aistudio.google.com/docs/models/gemini-3-flash-preview)、[3.6 Flash](https://aistudio.google.com/docs/models/gemini-3.6-flash)を使う。対応表にないIDと画像対応の照会に失敗したモデルには画像を添付しない。

## MCPとトレース

ACPとstdio MCPはPNGをMCPの`image` contentとして返し、構造化結果には数値と凡例だけを残す。内蔵PartnerとACPは画像をトレースに渡す前に分離する。内蔵Partnerは画像付きリクエストの失敗時にプロバイダの応答本文を表示しない。応答本文に入力の画像が含まれることがあるためである。保存形式と編集権限は変更しない。
