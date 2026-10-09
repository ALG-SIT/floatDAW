# 0080 AI Partnerのプロバイダー連携と外部MCPの利用性

## 目的

キーワードベースの疑似AI入力を、実際のLLMと対話するAI Partnerへ置き換える。ローカルモデル（Ollama、LM Studio等）とクラウドモデルを交換可能なprovider境界から利用できるようにし、Claude Desktop等の外部エージェントも既存MCP Tool API経由で同じDAWを操作できるようにする。

設計判断は `docs/adr/0080-ai-provider-boundary-and-credentials.md` を正典とする。

## 製品・アーキテクチャ不変条件

- AIはプロジェクト状態を直接変更しない。内部AI・外部MCP・UI操作は同一のTool API / Command / CommandBusを使う。
- 既定はProposeOnly。AI出力はスキーマ検証、capability、precondition、policy、base revision確認を通し、計画／StructuredDiff／Preview／採用／Undoへ接続する。
- LLMの説明文を事実の根拠にしない。対象、数値差分、適用結果、失敗、警告はエンジン生成データを正とする。
- APIキー、Bearer token、認証情報をproject、history、prompt log、frontend log、クラッシュログへ保存しない。OSの安全な資格情報保存を使い、取得できない環境ではsession-onlyを選べるようにする。
- local-first。ローカルprovider選択時にプロジェクト内容を外部へ送らない。クラウドproviderへ送る内容と対象範囲を実行前に明示する。
- endpointはloopback既定。任意URLを許す場合はSSRF、平文HTTP、認証ヘッダー転送、redirectを明示的に制限する。
- 音声全体を無条件にLLMへ送らず、EngineSnapshot、選択対象、解析値、Action Registry、必要な文脈だけを構造化する。

## provider境界

- `AiProvider`相当の交換可能な境界を非RT層に置く。
- Ollama: 公式APIまたはOpenAI互換local endpoint。
- LM Studio: OpenAI互換local endpoint。
- Gemini: 現行の公式generateContent API。モデル名は設定で選択し、固定の古いモデル名へ埋め込まない。
- provider capability（tool calling、JSON schema、streaming、model list、context length）を明示し、未対応機能は安全に縮退する。
- 応答は自由文から正規表現でCommandを抽出せず、schema constrained tool/plan表現を使う。

## UI要件

1. Settingsにprovider、endpoint、model、接続テスト、credential登録／削除を追加する。
2. Partnerタブと下部AI dockで複数ターンの会話ができ、送信、生成中、取消、失敗、再試行、outdatedを区別する。
3. 各発話に対象範囲とproviderを表示する。クラウド送信時は何を送るか確認可能にする。
4. LLMが作成した計画は既存proposal/draft UIへ入り、部分選択、strength、preview、adopt/reject/refine、Undoを再利用する。
5. provider未設定／停止中でもDAW本体と外部MCPは完全に利用可能で、AIタブだけが設定導線を表示する。
6. 外部MCP向けに、DAW内で接続を有効化・token発行・失効・接続先表示・最小設定例コピーができる。既存のloopback HTTP認証とstdio bridgeを二重実装しない。

## 外部MCP受け入れ条件

- Claude Desktop等が接続するための実際の設定例をOS別に文書化する。秘密値そのものは文書やログへ出さない。
- 外部MCPから `get_capabilities` / state query / proposal作成ができ、UIへproposalが現れ、人間が採用でき、履歴とUndoへ同じ粒度で残る。
- 外部MCPの操作はtransport名ではなく、認証済みprincipalに付与されたgrantで認可する。`ReadOnly`/`ProposeOnly`は編集をcommitできず、`ExecuteSafe`は許可された編集をCommandBus経由で反映できる。破壊的操作は対象revisionと内容に束縛した一回限りの明示承認を要する。詳細は[ADR-0109](../adr/0109-shared-production-skills-api.md)に従う。

## テスト

- providerごとにHTTPをmockし、モデル一覧、成功、streaming、取消、timeout、429/5xx、不正JSON、tool schema違反、base revision stale、secret redactionを検証する。
- Ollama/LM Studioが未起動でも起動・保存・通常編集が壊れない。
- Gemini keyなし／不正keyでも資格情報がエラー表示へ漏れない。
- UI test、Rust unit/integration、Tool API/MCP roundtrip、desktop build/typecheckを実行する。
- 可能なら実ローカルproviderのsmoke testを環境依存テストとして用意し、CI必須にはしない。

## 段階的な完了条件

このタスクが一度に大きすぎる場合、実装前に設計ADRと分割タスクを作る。ただし「チャットUIだけ」「設定画面だけ」を完成扱いにしない。最小の縦切りは、少なくとも1つのローカルproviderとGeminiが、同じprovider境界から実際に会話→schema validated plan→既存draft/proposal→人間採用→Undoまで通ること。外部MCP設定導線も同じフェーズで閉じる。

## 成果物

- 必要なADR／分割タスク
- コード・テスト・利用手順
- `docs/reports/0080_ai_partner_provider_and_external_mcp_report.md` または分割タスクを統合したphase summary
