# AIパートナー包括監査 修正・実推論検証レポート

作成日: 2026-09-22
基準文書: `docs/reports/2026-09-21_ai_partner_capability_ux_audit.md`

## 実装結果

- AIROUTE: 無選択はプロジェクト全体を対象とする。明白な質問・編集・編集禁止を決定論的に分類し、判定が曖昧なときだけJevを使う。route理由とconfidenceをUI/RPCへ返す。条件付きの「既存曲なら変更しない」は、全体の編集禁止にはしない。
- AITOOL: Mix、Effect、MIDI、Audio clip、Song structure/partごとに小さいschemaへ分割した。モデルは短いaliasだけを返し、UUIDと既存IDはバックエンドが解決する。Mediaは許可リスト外を拒否する。LM Studioのembeddingモデルはchatの選択肢から除外する。
- AICTX: MIDIイベント、音域、ピッチクラス、ベロシティ、密度を要約する。Mix/音質の要求では最大10秒を実レンダーし、解析値を構造化コンテキストに追加する。FXパラメータ、ヘルスチェック、オートメーション、センドのルーティングを必要なrouteに追加する。未解析のときは聴感上の断定を禁止する。
- AIVAL: 型付きplanの検証が失敗したとき一度だけ修復し、説明文・検証理由・修復可能なplanを保持する。音楽的validationは、scale、range、bar、duplicate、polyphonyを検査する。全曲はstructureとトラック別partに分割し、中間成果物と、トラック単位で範囲を限定した修復（bounded repair）を保持する。Mixでクリッピングを検出した場合は一度だけ50% strengthに修正し、再測定する。
- AIREF: UIの自然言語Refineを専用のTauri/automation commandに接続した。AdjustはLLMがstrengthだけを返し、親Commandの数とkindはバックエンドが保持して、ONNX refineを許可する。Extend/ReplaceはCoreのrouting validationを通す。
- AIPREV: `compare_preview`は解析のみをJSONで返し、PCMは再生時にbinary IPCで遅延取得する。変更diffから代表範囲を自動選択し、raw/loudness-matched A/Bを切り替える。0 dBTP以上はAdopt付近で警告する。
- AIUX: 実stage、Cancel、route詳細、project/track/clip scopeセレクタ、sticky actions、全画面表示、ローカライズされたaction/status、音楽的Diff、依存step制約、構造Commandでのstrength非表示、会話/Draftのナビゲーション、repair card、段階生成artifact、根拠badgeを追加した。
- 受け入れ: 固定の10プロンプトについて、provider/model、route、context/schemaのバイト数、latency、validation、repair、Draft、preview、Cancel/Retry、ソースハッシュ、セッションロック、残留プロセスをJSONLに記録する隔離ハーネスを追加した。

## 実モデル検証

### ローカルLLM（LM Studio、Qwen3.6 35B A3B）/ デモプロジェクトの一時コピー

- 一般質問: 11.34秒、`answer_only`、成功。
- テンポ/トラック数: 3.20秒、`answer_with_project_context`、112 BPM / 6トラックを回答。
- 選択トラックの説明: 28.09秒、成功。
- Gain、Reverb、Leadに沿ったcounter melody: 各240秒でprovider待ちがtimeout。Draftなし、プロジェクトrevisionは不変。
- 4小節MIDIトラック: 60.22秒、3変更のDraftを生成。1秒A/Bは完全忠実度（full fidelity）で、クリッピングなし。Current -25.83 LUFS / -12.63 dBTP、Proposed -17.76 LUFS / -6.25 dBTP。
- Refine親Draft: 47.12秒、6変更、コンテキスト58,973 bytes、schema 1,116 bytes。A/Bはちょうど -1.00 LU / -1.00 dBTP。自然言語Adjustは26.78秒で子Draftを生成し、`llm_strength_then_optional_onnx` routeを記録。
- Cancel/Retry: 1.02秒でcancelを確認し、retryは4.25秒で回答成功。
- 元プロジェクトのSHA-256、revision、セッションロック、残留プロセスの整合性ゲートは成功。

### Gemini API

公式のモデル一覧で2モデル（gemini-3.8-flash、gemini-3.6-flash）を確認した。両モデルでGain/MIDI/Refineを実行したが、全要求がAPI側の `503 high demand` で終了した。アプリのvalidation失敗とは区別する。整合性ゲートは成功している。

### UI

- 実バックエンドに接続したヘッド付きChromiumで、112 BPM、6トラック、プロジェクト全体の範囲、AI Partnerパネルを確認。フロントエンドとバックエンドのrevisionは一致し、未処理のエラーはなかった。
- デバッグビルドのネイティブWKWebViewでも同じ一時コピーを開き、AI Partnerパネル、`参照する範囲: プロジェクト全体`、日本語表示をAccessibility treeと画面で確認した。

## 実環境で未達だった受け入れ項目

- 空プロジェクトの16小節4トラック段階生成は、300秒runと600秒runの双方がrequest timeoutになった。どちらもDraft 0件、プロジェクトrevisionとソースハッシュは不変で、セッションロックの解放とプロセス終了までは成功した。段階生成とトラック別repairの実装は存在する。このモデル/ホスト構成での全曲生成の実時間受け入れは未達である。
- Gemini API（2モデル）は今回の時間帯に503となり、受け入れを完了できなかった。provider回復後に同じJSONLハーネスを再実行する。
- nullオーディオバックエンドでは、UI検証中に約5.4〜5.9 msのxrun通知が出た。UI状態の同期とAI機能の失敗ではない。ただし、実デバイスの性能値とは扱わない。

## 品質ゲート

- `cargo fmt --all -- --check`: 成功
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功
- `cargo test --workspace`: 成功（benchmark/release-onlyの既存ignored testを除く）
- `cargo test -p float-desktop --lib`: 49件成功
- `cargo clippy -p float-desktop --all-targets -- -D warnings`: 成功
- `cargo test -p float-tools`: 統合テスト43件を含めて成功
- `apps/desktop npm run build`: 成功
- `apps/desktop npm test -- --run`: 45ファイル / 425テスト成功
- `scripts/test_ai_partner_accept.py`: 9件成功
- `scripts/agent_accept.sh`: 成功（peak 0.5、48,128 frames、discontinuities 0）
- Tauri automation contract: 2件成功
- capability lint: 2件成功
