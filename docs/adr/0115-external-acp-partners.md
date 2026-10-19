# ADR-0115: 外部ACPエージェントをPartner画面から使う

- 状態: 採用
- 日付: 2026-10-19

## 目的

利用者が契約しているCodexやClaude Agentを、Float DAWのPartner画面から使えるようにする。認証と課金は各エージェントが管理し、Floatは会話と制作操作の接続を担当する。

## 実行方式

Partner画面で内蔵Partner、Codex、Claude Agentを選ぶ。会話と接続は方式ごとに分け、実行中の切り替えを禁止する。内蔵Partnerのモデル呼び出しループに外部エージェントを入れず、外部側の実行ループとACP v1で通信する。

Rust側が、固定したnpmパッケージを`npx --yes`で起動する。初回取得にはNode.jsとnpm、ネットワークが必要である。FloatにはClaude CodeやCodex本体の改変物を同梱しない。

- Codex: `@agentclientprotocol/codex-acp@2.2.2`
- Claude Agent: `@agentclientprotocol/claude-agent-acp@0.93.0`

ACPの改行区切りJSON-RPCを扱い、フレーム、イベント数、入力サイズに上限を設ける。通信とプロセスは専用の非RTランタイムで管理する。自動操作用の一時ランタイムが終了しても接続を維持する。

## 認証

接続前に、依頼文と要求された曲の情報を外部サービスへ送ることへの同意を得る。ACPの初期化応答にある認証方法を画面へ表示する。認証方式や利用枠をFloatで作り直さず、アダプターの認証を使う。

CodexのChatGPTログインはエージェントが進める。Claudeの端末認証は同じアダプターの起動引数に、通知された認証用引数を加えてPTYで実行する。画面には端末出力と入力欄を表示する。正常終了後はACP接続を作り直す。停止・切断とログインの完了が重なった場合も、停止済みの接続を復活させない。

認証情報は各エージェントが管理する。Floatの設定や会話ログにキーやログインコードを保存しない。ログイン端末の出力は画面内の一時状態に置き、ログイン終了時に消す。認証方式による課金先の違いはエージェントの設定に従う。サブスクを使う場合はChatGPTまたはClaude Subscriptionを選ぶ。

## 制作操作と権限

ACPセッションには、接続専用の認証付きloopback MCPサーバーを渡す。公開する操作は共通Agent APIの許可リストから選び、それぞれのJSON Schemaを個別のMCPツールとして公開する。変更は既存のToolApiとCommandBusを通り、revision検査、一括反映、履歴を保つ。

各依頼にrun IDとUndoグループを割り当てる。Draftの所有者はGUI側に保ち、利用者が既存のDraft画面で採用できるようにする。外部エージェントには承認証票の発行・消費、Draftの採用、Undo/Redoの操作を公開しない。破壊的な変更はDraftとして提示し、利用者がFloatで承認する。

ACPのツール実行許可は、エージェント自身のツールを実行する許可である。DAWの破壊的変更への承認を兼ねない。モデルの返答、ツールのタイトル、終了理由も、DAWの変更や検証が成功した証明にはしない。

制作操作は依頼の実行中だけ受け付ける。停止は実行中の操作との順序を確定してから新しい操作を拒否し、ACPキャンセルと切断を行う。すでに反映した編集は履歴とUndoに残す。

## ファイルと端末

エージェントの作業フォルダーには接続専用の一時ディレクトリを使い、プロジェクトの保存先を渡さない。ACPクライアントのファイル読み書きと一般端末機能は公開しない。エージェント自身のツールが要求する実行許可は利用者に提示する。

一時ディレクトリはOSのsandboxではない。利用者がエージェントの内蔵ツールへ許可した操作には、そのエージェントのsandboxと設定が適用される。FloatのMCPに対する権限と、OS上のファイルアクセスを区別する。

## 対応範囲

外部エージェントの編集対象は曲全体である。内蔵Partnerの選択範囲制限、独自の音楽向けツール、編集後の自動測定は、この接続からは実行しない。測定には共通APIの音声解析とプレビューを使う。ACPの終了理由は会話の終了として扱い、音声の合格判定には使わない。

外部の会話はアプリ実行中に保持する。再起動をまたぐセッション再開、モデル設定の切り替え、音声の直接入力は対応範囲に含めない。

## 依存関係

`rmcp`を既存と同じ版でdesktopへ追加し、型付きMCPサーバーを構成する。`portable-pty` 0.9（MIT）を端末認証に使う。Tokioのprocessとio-util機能を有効にする。いずれも非RTのACP接続内だけで使い、音声コールバックへ持ち込まない。

## 参照

- [ACP v1](https://agentclientprotocol.com/protocol/v1/overview)
- [ACP端末認証](https://agentclientprotocol.com/protocol/v1/authentication)
- [Zedの外部エージェント](https://zed.dev/docs/ai/external-agents)
- [Claude Codeの製品組み込み条件](https://code.claude.com/docs/en/legal-and-compliance)

## 会話画面とモデル選択

接続後の認証方法はアカウントメニューへ収め、会話画面には接続状態とモデルの選択を置く。モデル一覧をFloat側で固定せず、ACPの`configOptions`から`category: model`のselectを読み、`session/set_config_option`で変更する。カテゴリを省略するエージェントは`id: model`を使う。選択肢と現在値は応答と`config_option_update`で同期する。接続先がモデルを公開しない場合は既定値で動作する。

ホストはセッションで広告されたモデルの値だけを受け付ける。モードや許可を変更する設定は公開しない。モデル変更もプロンプトと同じbusy境界で直列化し、失敗時は直前の選択を維持する。

会話のレイアウトと作業の縦型進捗表示を内蔵・外部で揃え、対象ピッカーは置かない。内蔵Partnerの依頼も曲全体を参照する。対象は依頼文で伝え、編集時のCommandBus検証とrevision検査は保つ。

参照: [ACP Session Config Options](https://agentclientprotocol.com/protocol/v1/session-config-options)。
