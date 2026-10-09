# ADR-0008: MCP認証トークンの有効期間

- 状態: 採用
- 日付: 2026-06-12

## 背景

Streamable HTTPには、起動単位で失効する境界と、承認済み接続ごとの認証情報が必要である。MCP session IDは会話を識別するものであり、認可情報として使わない。

## 決定

- 起動時にCoreのメモリ内でランダムなlaunch secretを生成する。
- Coreが接続を承認した後、launch secretに名前空間を結び付けたランダムなconnection トークンを発行する。
- 発行したトークンをCore所有のメモリ内registryへ記録する。launch secretの形式に一致するだけでは認可しない。
- トークンは`Authorization: Bearer ...`だけで送る。
- HTTP トークンをプロジェクト、WebView storage、ログ、Command 履歴へ保存しない。
- 切断またはユーザーの明示操作でconnection トークンを失効させる。
- プロセス終了時にlaunch secretと全connection トークンを無効にする。
- MCP session IDはトランスポート識別子として扱い、権限を与えない。
- HTTPは`127.0.0.1`だけにbindし、Hostと設定済みOriginの検証を続ける。

peer credentialによる検証を強化するまでは、既存のUDS launch トークンを互換性のために残す。

## 理由

接続ごとのregistryをCoreが保持すれば、プロセス終了前でもトークン単位で失効できる。トークンを永続化しないことで、再起動後の認証情報の再利用を防ぐ。

## 影響

クライアントは再起動後に再接続し、新たに承認されたトークンを受け取る。launch secretのトークン形式だけを知るクライアントには権限を与えない。
