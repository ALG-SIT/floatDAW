# AIパートナー包括監査 修正・実推論検証レポート

作成日: 2026-09-22
対象ブランチ: `codex/ai-partner-audit-remediation`
基準文書: `docs/reports/2026-09-21_ai_partner_capability_ux_audit.md`

## 実装結果

- AIROUTE: 無選択はproject scope。明白な質問・編集・編集禁止を決定論的に分類し、曖昧時だけJevを使う。route理由とconfidenceをUI/RPCへ返す。条件付きの「既存曲なら変更しない」は全体の編集禁止にしない。
- AITOOL: Mix、Effect、MIDI、Audio clip、Song structure/partごとの小さいschemaへ分割した。モデルは短いaliasだけを返し、UUIDと既存IDはbackendが解決する。Mediaはallowlist外を拒否する。LM Studioのembedding modelはchat選択肢から除外する。
- AICTX: MIDI event、音域、pitch class、velocity、densityを要約する。Mix/音質要求だけ最大10秒を実レンダーし、解析値をstructured contextへ追加する。FX parameter、health、automation、send routingを必要なrouteへ追加する。未解析時は聴感上の断定を禁止する。
- AIVAL: typed planの検証失敗を一度だけ修復し、説明文・検証理由・repairable planを保持する。音楽validationはscale、range、bar、duplicate、polyphonyを検査する。全曲はstructureとtrack別partへ分割し、中間artifactとtrack単位のbounded repairを保持する。Mixでclippingを検出した場合は一度だけ50% strengthへ修正して再測定する。
- AIREF: UIの自然言語Refineを専用Tauri/automation commandへ接続した。AdjustはLLMがstrengthだけを返し、親Commandの数とkindをbackendが保持してONNX refineを許可する。Extend/ReplaceはCoreのrouting validationを通す。
- AIPREV: `compare_preview`は解析のみをJSONで返し、PCMは再生時にbinary IPCで遅延取得する。変更diffから代表範囲を自動選択し、raw/loudness-matched A/Bを切り替える。0 dBTP以上をAdopt付近で警告する。
- AIUX: 実stage、Cancel、route詳細、project/track/clip scope selector、sticky actions、full-screen、localized action/status、音楽的Diff、依存step制約、構造Commandでのstrength非表示、会話/Draft navigation、repair card、段階生成artifact、根拠badgeを追加した。
- 受け入れ: 固定10 prompt、provider/model、route、context/schema bytes、latency、validation、repair、Draft、preview、Cancel/Retry、source hash、session lock、残留processをJSONLへ記録するisolated harnessを追加した。

## 実モデル検証

### LM Studio / Qwen3.6 35B A3B / Demo.floatprojの一時コピー

- 一般質問: 11.34秒、`answer_only`、成功。
- tempo/Track数: 3.20秒、`answer_with_project_context`、112 BPM / 6 Trackを回答。
- 選択Track説明: 28.09秒、成功。
- Gain、Reverb、Lead沿いcounter melody: 各240秒でprovider待ちがtimeout。Draftなし、project revision不変。
- 4小節MIDI Track: 60.22秒、3変更のDraftを生成。1秒A/Bはfull fidelity、clippingなし。Current -25.83 LUFS / -12.63 dBTP、Proposed -17.76 LUFS / -6.25 dBTP。
- Refine親Draft: 47.12秒、6変更、context 58,973 bytes、schema 1,116 bytes。A/Bはちょうど -1.00 LU / -1.00 dBTP。自然言語Adjustは26.78秒で子Draftを生成し、`llm_strength_then_optional_onnx` routeを記録。
- Cancel/Retry: 1.02秒でcancelを確認し、retryは4.25秒で回答成功。
- 元ProjectのSHA-256、revision、session lock、残留processのintegrity gateは成功。

### Gemini API

公式model listで `gemini-3.8-flash` と `gemini-3.6-flash` を確認した。両modelでGain/MIDI/Refineを実行したが、全要求がAPI側の `503 high demand` で終了した。アプリのvalidation失敗とは区別し、integrity gateは成功している。

### UI

- 実backendへ接続したheaded Chromiumで112 BPM、6 Track、project scope、AI Partner panelを確認。frontend/backend revision一致、unhandled errorなし。
- debug bundleのnative WKWebViewでも同じ一時copyを開き、AI Partner panel、`参照する範囲: プロジェクト全体`、日本語表示をAccessibility treeと画面で確認。

## 実環境で未達だった受け入れ項目

- 空projectの16小節4 Track段階生成は、300秒runと600秒runの双方がrequest timeout。どちらもDraft 0件、project revisionとsource hashは不変で、session lock解放とprocess終了まで成功した。段階生成・track別repairの実装は存在するが、このmodel/host構成での全曲生成の実時間受け入れは未達として扱う。
- Gemini 3.8/3.6 Flashは今回の時間帯に503のため、provider回復後に同じJSONL harnessを再実行する。
- null audio backendではUI検証中に約5.4〜5.9 msのxrun通知が出た。UI state同期とAI機能の失敗ではないが、実デバイス性能値とは扱わない。

## 品質ゲート

- `cargo fmt --all -- --check`: passed
- `cargo clippy --workspace --all-targets -- -D warnings`: passed
- `cargo test --workspace`: passed（benchmark/release-onlyの既存ignored testを除く）
- `cargo test -p float-desktop --lib`: 49 passed
- `cargo clippy -p float-desktop --all-targets -- -D warnings`: passed
- `cargo test -p float-tools`: 43 integration testsを含めpassed
- `apps/desktop npm run build`: passed
- `apps/desktop npm test -- --run`: 45 files / 425 tests passed
- `scripts/test_ai_partner_accept.py`: 9 passed
- `scripts/agent_accept.sh`: passed（peak 0.5、48,128 frames、discontinuities 0）
- Tauri automation contract: 2 passed
- capability lint: 2 passed
