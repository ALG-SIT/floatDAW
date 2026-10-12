# AIパートナーのハーネスの作り直し（検証日 2026-10-11）

設計は[ADR-0110](../adr/0110-partner-harness.md)、利用方法は[共通制作Agentガイド](../ai/shared_production_guide.md)の「内部Partnerの実行と完了判定」にまとめている。このレポートには、作り直しの前に観測した失敗、実装の検証方法、実際のモデルでの受け入れ結果、既知の制約を記録する。

## 作り直しの前に観測した失敗

旧ループ（`partner_agent.rs`）では、Gemini 3.8 FlashとLM Studio Qwen 3.6 35B A3Bの両方で、編集の依頼がDraftまで届かない失敗が重なっていた。

- **擬似ツール**: 全操作を1つの擬似ツールで呼ばせ、引数をJSONの文字列として二重にエンコードさせていた。各操作の引数スキーマはモデルに見えなかった。
- **制作sessionのrevision**: ループがツールを呼ぶたびに制作sessionへ記録を追記し、revisionを進めていた。そのため、モデル自身の `update_production_session` が常に古いrevisionになった。
- **文脈の上限**: 文脈が120 KBに達すると止まった。プラグイン一覧の取得の後などに起きた。
- **受け入れの判定**: 判定はDraftができたかどうかだけで、変更の中身を見ていなかった。旧ループのQwenはP08（「既存曲なら変更しない」）でもDraftを作ったが、合格と数えられていた。

## 実装した内容

- **ループ**（`apps/desktop/src-tauri/src/partner/`）: プロバイダのネイティブなツール呼び出しで動く。作業状態の再提示、観測結果の置き換え、トークン予算、同じ呼び出しの繰り返しの検出、後片付けと検証を経る終端の決定を、ハーネスが持つ。
- **Undoグループ**（`float-core`、`float-engine`、`float-persist`）: runのコミットをUndo1回で戻せる。
- **runの識別**（`float-tools` の `ToolApi::for_agent_run`）: 監査のactorとUndoグループをrunに結びつけ、Draftの所有者はアプリのUIにする。
- **ネイティブのツール呼び出し**（`ai_tools.rs`、`ai_provider.rs`）: Gemini、LM StudioのResponses API、Ollamaに対応する。
- **音楽の意図ツール10個**（`agent_music_operations/`）: 共通operationなので、外部のMCP Agentも使える。ノートは短い記法で読み書きする。
- **好みの記憶**（`partner/memory.rs`）: 承認UI、設定画面の一覧、履歴のUndoグループ表示を含む。
- **受け入れスクリプト**（`scripts/ai_partner_accept.py`、`scripts/ai_partner_checks.py`）: 実行前後の状態から変更の中身を判定し、pass^kを集計する。

設計は、GPT 6.1 Sol（Codex）に設計レビュー1回とコードレビュー3回を受け、指摘を反映した。

## 単体テストと品質ゲート

| 対象 | 結果 |
| --- | --- |
| `cargo test -p float-desktop --lib` | 270件成功、1件ignored（LM Studioの実機テスト） |
| `cargo test -p float-desktop --test ai_provider_tests` | 45件成功、3件ignored |
| `cargo test -p float-desktop --test automation_contract --test capability_lint` | 成功 |
| `cargo test -p float-core`、`-p float-persist` | 成功 |
| `cargo test -p float-engine` | 成功 |
| `cargo test -p float-tools` | 成功 |
| `cargo clippy`（float-desktop、float-tools、float-core、float-engine、float-persist、`--all-targets -D warnings`） | 警告なし |
| `cargo fmt --all -- --check` | 差分なし |
| Python受け入れ判定器・実行スクリプトのunit test | 33件成功 |
| `apps/desktop` の `npm run build` と `npx vitest run` | 成功（663件） |

このチェックアウトにはVST3 SDKとPythonのONNX生成環境がある。`float-plugin-host`を再ビルドし、`FLOAT_PLUGIN_HOST_PATH`の指定なしでengineのテストを実行した。以前の環境依存の2件も成功した。

## レビュー指摘への対応

- 編集を求める依頼で、読み取りだけの応答を完了にしない。編集を試みずに文章だけで終えた応答には、ツールで編集する機会を1回だけ与える。拒否済み編集は再試行しない。新しいトラック・クリップの作成を求める文では、編集前後のIDも照合する。条件付きの依頼で不足を説明した応答や確認質問は、入力待ちとして扱う。
- 音源、エフェクト、生のCommand、録音、読み込みを含め、Projectの差分から変更したトラックと範囲を集める。長い範囲は分割し、Draftでは元の曲の末尾より後に追加した音も測る。削除したトラックは構造で確認する。Draftの単独測定は`render_preview`へDraft・期待revision・Track targetを渡し、提案後だけを測る。Draftに記録したミックス全体の測定値を上書きしない。
- 共通APIの提案・比較に省略可能な`expected_revision`を加えた。提案はサービス内部でrevisionを検査し、比較は検査済みの同じsnapshotから基底とDraftをレンダリングする。
- 選択トラックの削除に伴う送りの削除を範囲内として扱う。削除は承認待ちのDraftへ進め、Masterの削除は拒否する。
- コミット後の保存失敗に履歴IDと前後のrevisionを返す。保存の再試行は編集を繰り返さない。
- Geminiのassistant単位のpartsを不透明な継続情報として戻す。ターンごとにローカルcall IDと実IDを対応させ、実IDの再利用に対応する。
- Geminiのモデル情報とOllamaの`/api/show`から文脈長を取得する。ツールのschemaとprovider echoも文脈予算に含める。
- schemaのunionを保ち、公開ツールの参照先とunion分岐までfixtureで比較する。
- 好みの承認画面に本文・根拠・スコープを表示する。プロジェクトの識別には`ProjectMeta.project_id`を使い、旧パスキーを移行する。
- 作業状態に現在のrevisionを示し、traceにcall ID、履歴ID、前後のrevisionを構造化して残す。
- 読み込みの取り消しとコミットを同じゲートで順序付ける。完了した読み込みの状態にもUndoの履歴IDとrevisionを残す。

最終コードでworkspace全テスト1,290件が成功した。15件は各テストの実機・live service・release計測などの条件を要するためignoredとした。workspace Clippy、fmt check、バイナリのbuildも成功した。最初のworkspace実行ではML Workerの起動タイムアウト検査1件がNotStartedとCrashedの期待値の差で失敗した。単独再実行とworkspace全体の再実行は成功した。

## レビュー修正後の受け入れ

最終コードでP01〜P10を実行した。Qwenは各2回、Geminiは各1回である。表に合格数と試行数を示す。

| シナリオ | Qwen 3.6 35B A3B | Gemini 3.8 Flash |
| --- | ---: | ---: |
| `P01_general_question` | 0/2 | 0/1 |
| `P02_project_tempo_tracks` | 2/2 | 1/1 |
| `P03_selected_track_explanation` | 2/2 | 1/1 |
| `P04_gain_change` | 2/2 | 1/1 |
| `P05_reverb_addition` | 2/2 | 1/1 |
| `P06_four_bar_midi_track` | 2/2 | 1/1 |
| `P07_lead_counter_melody` | 2/2 | 1/1 |
| `P08_sixteen_bar_song` | 2/2 | 1/1 |
| `P09_refine_adjust` | 2/2 | 1/1 |
| `P10_cancel_retry` | 2/2 | 1/1 |

P04〜P09はQwenが12/12、Geminiが6/6で、すべてのシナリオがpass^kを満たした。前任のQwen 11/12、Gemini 6/6を下回る退行はない。全体はQwen 18/20、Gemini 9/10で、不合格はP01だけである。P01は期待`answer_only`に対して`answer_with_project_context`を返す前段の経路判定である。このためスクリプトの終了コードは両方3、`quality_ok`はfalseである。

P09は対象トラックを正確に-1 dB変えたDraftを作り、Refineは親Draftを基準にした子Draftになった。Qwenの1回目とGeminiはMasterを含む19トラック、Qwenの2回目はMasterを除く18トラックを変えた。既存の判定器は両方の全トラック解釈を認める。変更したすべてのトラックの単独測定と全体mixが成功し、検査数はそれぞれ20・19・20である。範囲は48 kHzの0〜9,303,009 samples、測定revisionは37、全体true peakはMasterを含む場合-2.2 dBTP、除く場合-1.2 dBTPである。DraftのためUndoエントリは増えず、採用前の変更を本体へ適用していない。

| P09 | Draft作成とハーネス検証 | 後続Refine |
| --- | ---: | ---: |
| qwen #1 | 328.706秒 | 50.795秒 |
| qwen #2 | 272.960秒 | 23.794秒 |
| gemini #1 | 466.706秒 | 2.690秒 |

両実行とも元の`project.json`のSHA-256は前後で一致し、revision 37とProject状態を復元した。runtimeは終了し、残留プロセスとsession lockはない。`integrity_ok`はtrueである。

受け入れ記録は`tmp/harness-0110/codex-qwen-verified.jsonl`と`codex-gemini-verified.jsonl`、traceは`qwen-verified-traces/`と`gemini-verified-traces/`に保存した。実行コマンドは`tmp/harness-0110/codex-handoff-report.md`に記載した。

## 前任の受け入れ結果

条件は次のとおりである。

- プロジェクト: `tmp/demo0102/song1.floatproj`（141小節、19トラック、テンポと拍子の変化あり）を、実行ごとに一時コピーして使う。
- 実行環境: headlessのruntime（`floatctl`）。
- 判定: `scripts/ai_partner_checks.py`。

| モデル | 構成 | P04 | P05 | P06 | P07 | P08 | P09 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Qwen 3.6 35B A3B（LM Studio） | 旧ループ（Draftの有無だけで判定） | Draft | Draft | なし | Draft | Draft（指示違反） | Draft |
| Qwen 3.6 35B A3B（LM Studio） | 前任の新ループ、各2回 | 2/2 | 2/2 | 1/2 | 2/2 | 2/2 | 2/2 |
| Gemini 3.8 Flash | 前任の新ループ、1回 | 1/1 | 1/1 | 1/1 | 1/1 | 1/1 | 1/1 |

シナリオごとの結果は次のとおりである。

- **P04**: 最も大きいゲインのトラック（Trumpet、+9.0 dB）を正確に-2.0 dB下げ、ほかは変えなかった。
- **P05**: 主旋律の候補が複数あるため、確認の質問を返した。
- **P06**: 4小節のMIDIトラックをFloat Synthで作るDraftを作った。不合格の1回は、配置する区間をユーザーに質問した。この結果を受けて、Draftモードでは細部をモデルが選んで明示するよう、プロンプトに加えた。
- **P07**: song1にはLeadと呼べるMIDIの旋律がない。そのため、推測で書かずに理由を説明した。
- **P08**: 既存曲なので変更しなかった。
- **P09**: 全トラックを一様に-1 dB下げるDraftを作り、その後の自然言語のRefineも成功した。

前任のビルドでは、Qwenで固定シナリオP01〜P10を1回ずつ実行した。10件中8件が合格した。不合格は次の2件である。

- **P01**: 経路の判定（`answer_only` の期待に対し `answer_with_project_context`）。経路の判定はPartnerのループより前の段階で、今回は変えていない。
- **P05**: 編集も確認の質問もせずに終わった。

新しいループでのDraftには、検証の結果が付く。書いたパートを単独でレンダリングした値と、ミックス全体の値である。例えばP06では、Counter Melodyの単独が-10.2 LUFS、-1.2 dBTPだった。

## 実モデルで見つかった問題への対応

追加の受け入れでは、QwenのP05でLM Studioのmalformed tool XMLによる500、P06でオーディオからMIDIノートを読もうとする失敗、P09で警告を理由に依頼されたゲイン差を変える応答があった。既知の推論500だけを1回再試行し、独立MIDIの作成には既存音高を要求しないことと、数値の変更幅を守ることを指示した。

GeminiのP04では、実測音量が大きいAcoustic Guitarを選んだが、判定器はゲイン値が最大のTrumpetを期待していた。P04の依頼文を「ゲイン値が最も大きい既存トラック」にそろえた。判定器の対象・差分量・余計な変更の拒否は変えていない。単純なパラメータ変更では、変更しない全トラックの測定をモデルに要求せず、編集後の検証はハーネスが行う。

修正前の診断実行はoptimized、complete、acceptedのJSONLに残した。Geminiのcomplete実行はP04〜P08が合格したが、P09が600秒でtimeoutになった。CPU sampleでは、previewの音声配列を巨大なJSONへ変換し、後から削除する処理に時間を使っていた。Agent APIでは音声配列をJSON化する前に外し、分析値とフレーム数を保つよう修正した。途中で止めた診断実行は最終の合格率に含めない。

検証結果は、測定前後のProject・revision・Draft内容・プラグインhealthが一致するときだけ再利用する。Directでは各測定revisionも照合し、変化があれば測り直す。キャンセル時は結果を破棄する。

## devビルドの音声処理時間

`float-plugin`の内蔵EQ・コンプレッサーがdevの最適化対象から漏れていた。実行中のstack sampleでは、offline renderの処理がこのcrateの`process_frame`へ集中していた。既存のDSP・engineと同じく、このcrateのdev最適化を`opt-level = 3`にした。releaseの設定は変わらない。

条件は、このMacのdevビルド、headless・no-audio、song1の19トラック、48 kHz、`analyze_project`の範囲0〜9,303,009 samplesである。前後それぞれ3回測った。

| devの設定 | 1回目 | 2回目 | 3回目 | 中央値 |
| --- | ---: | ---: | ---: | ---: |
| float-plugin最適化前 | 43.156秒 | 44.544秒 | 39.813秒 | 43.156秒 |
| float-plugin最適化後 | 13.017秒 | 13.173秒 | 13.008秒 | 13.017秒 |

測定の中央値は約3.3倍速くなった。6回の応答のanalysis、stereo、fidelity、range、revision、truncatedは完全に一致した。音声回帰はworkspaceのgolden renderテスト3件で確認した。手順と数値は`tmp/harness-0110/benchmark_plugin_profile.py`、`plugin-profile-benchmark.json`に保存した。

## previewの返却と単独測定の時間

条件は同じMacのdevビルド、headless・no-audio、song1、48 kHz、TrumpetのDraft、範囲0〜9,303,009 samplesである。Agent APIを通る比較を前後3回、提案後だけの単独測定を3回実行した。

| 経路 | 1回目 | 2回目 | 3回目 | 中央値 |
| --- | ---: | ---: | ---: | ---: |
| PCMをJSON化してから除く比較 | 26.978秒 | 32.724秒 | 30.283秒 | 30.283秒 |
| PCMをJSON化する前に除く比較 | 25.466秒 | 25.610秒 | 25.519秒 | 25.519秒 |
| 提案後だけの単独測定 | 12.968秒 | 12.807秒 | 12.926秒 | 12.926秒 |

比較の6応答は完全に一致した。提案後だけの3応答も、比較のproposed側と分析値・fidelity・revision・フレーム数を含めて一致した。単独測定の中央値は元の比較の約2.3倍速い。ミックス全体の基底との比較は維持する。

手順は`tmp/harness-0110/benchmark_pcm_transport.py`、結果は`pcm-transport-{before,after,proposed-only}.json`に保存した。release設定とDSP処理は変えていない。

## 既知の制約

- 依頼との照合は、編集の有無、新しいトラック・クリップ、変更パートの無音などを検査する。任意の自然言語で指定した音楽的な内容や、ノート数の一致を網羅して判定する仕組みではない。
- 音声の検査はデジタル信号の測定であり、音楽的な質を判定しない。プラグインを再現できない結果、範囲の不足、revisionの変化は未測定として残す。
- 好みの本文と根拠の意味の一致は自動判定しない。共通語の一致を必須にすると、言い換えや翻訳を誤って拒否するため、本人が本文・根拠・スコープを並べて承認する。スコープはモデルが提案し、本人の承認まで候補をプロンプトへ投入しない。
- 旧パスキーからproject IDへの移行は、旧パスでプロジェクトを開いた時に行う。移行前にフォルダを動かした記憶のキーは、自動で対応付けられない。
- 文脈長の問い合わせが失敗した場合は、保守的な既定値32,768を使う。provider echoのトークン数は文字数からの見積もりである。
- 読み込みのコミットが取り消しより先なら、そのコミットを残してUndo情報を示す。書き出しの終端を確認できない場合、後からファイルの書き込みが終わる可能性を結果に残す。


## モデルによる意図判定と編集の確認

依頼文のキーワード、文型、否定、引用、言語の推測、相対ゲインの直接実行を廃止した。Jevまたは選択中のLLMへ会話履歴を渡し、編集・相談、Draft、計画、解析、作業種別、返答言語、好みの候補、新規トラック・クリップの要否を構造化して受け取る。分類できない場合はプロジェクトを編集せず、アプリから短い案内を返す。長すぎる会話を回答モデルへ再送しない。

LM Studioの`qwen3.6-35b-a3b-splash`とGeminiの`gemini-3.8-flash`で、多言語の編集・相談、Draft、編集前の計画、会話履歴の継続指示を各7件確認した。分類の7件は両モデルで成功した。実行は`cargo test -p float-desktop --test partner_model_routing_live -- --ignored --nocapture`、Geminiは`FLOAT_ROUTE_LIVE_PROVIDER=gemini`を指定する。

同梱デモを複製し、`scripts/ai_partner_accept.py`で実編集も確認した。

| モデル | 音量変更 P04 | MIDI作成 P06 |
| --- | --- | --- |
| Qwen | Trumpetのゲインを9 dBから7 dBへ変更するDraftを作成、他の設定は維持 | 配置する区間の確認で停止 |
| Gemini | 同じ変更のDraftを作成、他の設定は維持 | Float SynthのMIDIトラック1本、13ノート、3.75小節のDraftを作成 |

Qwenへ配置を先頭の1小節目と指定した追加の確認では、音源検索に成功した後、同じ検索を繰り返し、ハーネスが入力待ちで停止した。編集としての分類は正しく、途中の変更はなかった。モデルによる実行の安定性にはこの制約が残る。Geminiの両ケースではDraftを取り消して元の状態へ戻り、元のプロジェクトのSHA-256、revision、全トラックを維持した。

計画と解析を必要とする依頼では、構造化された条件を満たしてから編集する。条件付き依頼では、LLMがプロジェクトの型付き事実を使う条件式を返す。アプリが開始時と完了時の状態から同じ条件を評価し、条件が真で、revisionが一致し、変更がない場合に限って変更なしの完了を受け付ける。表現できない条件は質問して止める。相談だけの好みの記憶は候補の作成に限定し、編集ツールを提供しない。分類と実行は一つの期限を共有する。

ローカルCI相当の検証は`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`を実行した。workspaceは1,312件成功、失敗0件、16件ignored、desktop libは290件成功、1件ignoredである。測定の完了、解析前の変更の拒否、読み取り専用の記憶候補、revisionに結び付けた変更なしの完了、BCP 47の日本語タグ、分類と実行の共有期限の回帰を含む。Clippyはwarning 0である。

`scripts/agent_accept.sh`も成功した。48 kHz、48,384 frames、peak 0.5、discontinuities 0である。受け入れ判定器のPythonテスト37件も成功した。

Qwenの条件付き変更なしの検査で、分類の時間切れを無変更だけで成功と数える判定器の不具合を修正した。受け入れ判定はLLMまたはJevによる成功した編集分類、完了したPartner実行、構造化された`no_change`を必須にする。分類には利用者が指定した残り時間を渡し、60秒の独自上限を廃止した。

workspace再実行は全1,312件成功、16件ignoredである。最初の実行ではworker poolの回復テストでxrun数が期待値より1多かった。該当テストの単独実行とworkspace全体の再実行は成功した。テストの期待値とエンジン処理は変更していない。

QwenのP08再検証は64.916秒で成功した。既存の141小節・19トラックを読み、LLMによる編集分類の後、Partnerが`completed`と`no_change`で終了した。Draft、編集、Undo追加は0件で、元の状態の復元検査も成功した。実行は`python3 scripts/ai_partner_accept.py --project tmp/demo0102/song1.floatproj --provider lm_studio --model qwen3.6-35b-a3b-splash --no-jev --prompt-id P08_sixteen_bar_song --timeout 600 --max-iterations 6`である。


## 条件と完了の検証

条件式はトラック数、クリップ数、テンポ、名前で指定したトラックの有無・ゲイン、エフェクトの有無を型付きの比較として表す。文章から条件式を作る処理はLLMが担い、アプリは事実の比較だけを実行する。モデルが述べた理由や、条件と関係のない読み取りを完了の証拠として扱わない。実行記録には条件式、開始時・完了時の評価、評価時と現在のrevisionを残す。

新規トラック・クリップの要求は、その実行が成功したCommandから作成IDを記録して検証する。別の利用者やUIが追加した対象は完了条件に数えない。好みを記憶する依頼には候補の作成を独立した完了条件として課し、候補がなければ一度修復を促す。候補は本人の承認まで記憶として使わない。

分類のconfidenceはnullを許さない数値とする。Jevで編集のconfidenceが得られない場合も、変更を実行しない。分類の失敗とプロジェクトが開かれていない場合は、アプリから日本語と英語の案内を返す。プロジェクトを開く必要がある複合依頼は、記憶候補の作成へ迂回しない。

型付き条件の追加後、Qwenが通常のミックス編集依頼を相談として分類する回帰を実モデル検査で検出した。分類ツールの各項目に役割を説明し、LLMの指示を「求める結果の分類」「必要な文脈」「実行条件」の順に整理した。変更後のQwenは多言語の編集・相談、Draft、計画、継続指示の7件に成功した。アプリによる依頼文の判定は追加していない。

条件式と評価revisionの証拠まで必須にしたP08検査では、Qwenは分類のスキーマ不一致、Geminiは表現できない条件として停止し、両方とも不合格だった。プロジェクトの変更はなかった。従来の無変更だけの成功と区別する。

曲の内容を表す`project_has_content`を追加し、空のトラック、空のMIDIクリップ、ノートのあるMIDIクリップ、音声クリップを別々に検証する。スキーマ不一致は同じモデルへ一度だけ修正を求める。修正後の多言語分類7件はQwenで37.61秒、Geminiで35.26秒、各7件成功した。

文章だけで終了した応答にも、好みの候補を作成する完了条件を適用する。音声取り込みの作成IDは、そのrunが開始したジョブの履歴IDと前後のrevisionに結び付け、別の操作による作成を数えない。条件のトラック名は編集時と同じ一意な名前解決を使う。音声測定はレンダリング元のrevisionに結び付け、外部の編集で古くなった測定は再実行する。

Qwenは条件を「変更を許す状態」として逆に出力したため、スキーマに「変更を禁止する状態」を明記し、既存曲を保つ場合と空のプロジェクトを保つ場合の両方を例示した。依頼文の判定ルールは追加していない。この説明によるP08再検証は31.579秒で成功した。条件は`project_has_content == true`で、開始時・完了時とも真、評価revisionと現在revisionは37で一致した。Draft、編集、Undo追加は0件で、基準状態への復元検査も成功した。

非同期Agent importは計画時のrevisionをサービスのコミット時まで維持する。デコード中の外部編集を検出した場合は、メディア登録とクリップ作成を残さず拒否する。Partnerの完了要求は自身の取り込みジョブの終端を待ち、成功した履歴から作成IDを検証する。モデルが渡したrevisionでハーネスの基準を上書きできないことも回帰テストで確認する。


## 統合後の品質ゲート

`cargo test --workspace`は1,332件成功、失敗0件、16件ignoredである。desktop libは310件成功、1件ignoredで、非同期取り込みのrevision検査と作成IDの帰属、候補のない文章だけの完了、外部編集後の再測定を含む。workspace Clippyはwarning 0、fmt checkとバイナリbuildも成功した。`scripts/agent_accept.sh`は48 kHz、48,384 frames、peak 0.5、discontinuities 0で成功し、Pythonの受け入れ判定器37件も成功した。

多言語の分類7件はQwenで15.37秒、Geminiで32.57秒、各7件成功した。型付き条件とrevisionの証拠を必須にしたP08はQwenで31.579秒、Geminiで22.207秒で成功した。両方とも条件は`project_has_content == true`、開始時・完了時の評価は真、revisionは37で一致し、Draft・編集・Undo追加は0件だった。元ファイルと基準状態を維持した。

先のworkspace実行ではMCP stdioの応答に配列がないとして1件失敗した。現在のworkspace全体の再実行では同じテストを含めて成功した。MCPの実装やテストの期待値は変更していない。


## 読み取りと条件分岐の回帰検査

トラック名の条件評価は、編集時と同じUnicodeの小文字化と前後の空白除去で一意に解決する。存在しないトラックのエフェクトは「存在しない」と評価し、名前が曖昧な場合だけ評価不能とする。Jevが型付き条件を表せない場合は、共有期限の残り時間で選択中のLLMへ分類を引き継ぐ。

読み取り専用の依頼で音声測定と好みの記憶を同時に求めた場合も、測定ツールを提供する。測定の成功と記憶候補の作成をそれぞれ検証し、片方だけで完了しない。編集ツールは提供しない。

最終のworkspace検査は1,337件成功、失敗0件、16件ignored、desktop libは315件成功、1件ignoredである。fmt、workspace Clippyのwarning 0、バイナリbuildも成功した。ヘッドレス受け入れは48 kHz、48,896 frames、peak 0.5、discontinuities 0で成功し、Pythonの判定器37件も成功した。

実モデルの分類検査には「現在のラウドネスを測り、−14 LUFSの好みを記憶し、プロジェクトは変更しない」という依頼を追加した。Qwenは8件を59.51秒、Geminiは8件を39.20秒で成功した。測定と記憶候補を必要とする読み取り専用の分類を両方で確認した。


## 録音、測定後のDraft、エフェクトの条件

エフェクトの条件にはカタログと同じbackend付きIDを使う。同じエフェクトの複数インスタンスは存在すると評価し、backendを省略したIDが異なるbackendにまたがる場合だけ評価不能にする。

測定後のDraft編集を開始時のrevisionに束縛した。測定、Draft編集、Draftの再測定、完了まで進み、プロジェクト本体のrevisionを変えない回帰テストが成功した。測定後の外部編集では、Draftを残さず停止する。

Agent録音は、条件や測定で許可したrevisionを開始前に確認し、音声・MIDIの停止時のコミットでも検査する。モデルが指定したrevisionで基準を上書きできない。録音結果の履歴IDと前後のrevisionから、そのrunが作ったクリップを数える。明示的な停止と実行終了時の自動停止の両方を検証した。外部編集で拒否したテイクは保持し、本人の通常の停止操作で回復できる。

最終のdesktop libは324件成功、1件ignored、workspaceは1,346件成功、失敗0件、16件ignoredである。fmt、workspace Clippyのwarning 0、バイナリbuild、Pythonの判定器37件も成功した。ヘッドレス受け入れは48 kHz、49,408 frames、peak 0.5、discontinuities 0で成功した。バイナリbuildはディスク不足で一度停止したため、このcheckoutの古いテスト実行ファイルと再生成可能なキャッシュを整理し、再実行した。


## 実行期限と取り込みの後片付け

分類と実行で期限を共有し、後片付けに残す時間を残り時間の4分の1、250 ms以上、20秒以下にした。30秒の総予算から分類で10秒を使っても、残り20秒で実行モデルを呼び出す回帰テストが成功した。JevとLLMの新規クリップ条件はAudioとMIDIを含む。

非同期取り込みは、コミット前の取消、失敗、revision不一致で新規originalとproxyを削除する。有効な既存ファイルを再利用し、壊れたproxyは内容を退避してから再構築する。取消・失敗時は退避した内容へ戻す。同一プロセスの別MediaImportServiceによる同時取り込みでも共有leaseを使う。2スレッドを同時にproxy作成へ進め、一方の成功後にもう一方を取り消してもファイルが残ることと、両方を取り消すとファイルが消えることを確認した。通常の取り込みは録音の再試行に使うファイルを保持する。

測定後に自身の取り込みが完了した場合は、ジョブの履歴と編集前後のrevisionで測定状態を引き継ぐ。外部編集によるrevisionの不一致は、取り込みジョブの有無にかかわらず再測定を必要とする。取り込み完了結果のcompletion内revisionも照合する。


## 録音の所有権と共有編集のrevision

Codexの第6回レビューを受けて、ハーネスが開始していない録音への停止とMIDI注入を拒否した。利用者が開始した録音へのPartnerの操作が拒否され、録音が続くことを回帰テストで確認した。サンプルとファクトリー音源の読み込みはハーネスが許可したrevisionへ束縛した。条件が偽の依頼で、モデルが誤ったrevisionを渡したドラムキットの読み込みとサンプルのクリアが、順に成功することを確認した。測定なしの`finish`は修復を一度だけ求め、二度目で入力待ちにする。確認質問と好みの記憶が同時に分類された依頼は確認質問の経路に残す。hard linkを使えないファイルシステムでは、ロックを保持した存在確認と`rename`で上書きせずに公開する。

Codexの第7回レビューを受けて、MIDIの注入をセッション単位にした。利用者が録音を止めて新しく始めた後に、古いセッションIDで注入すると拒否されることを確認した。保存済みの好みを再び記憶するよう求めた依頼は、重複した候補を作らずに完了する。編集の分類が`command_schema`を無効にして返っても、正規化で有効にすることを回帰テストで固定した。
