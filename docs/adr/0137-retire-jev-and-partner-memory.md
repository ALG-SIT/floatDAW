# ADR-0137: Jevと好みの記憶を廃止する

- 状態: 採用
- 日付: 2026-12-18
- 関連: [ADR-0080](0080-ai-provider-boundary-and-credentials.md)、[ADR-0109](0109-shared-production-skills-api.md)、[ADR-0110](0110-partner-harness.md)、[ADR-0127](0127-partner-cloud-send.md)

## 背景

内部Partnerには、外部の分類サービスJev（TypeSafe）と、利用者の好みを保存する「好みの記憶」があった。Jevは依頼の分類とSkill選択を外部サービスに任せる任意機能で、既定では無効であり、使われていない。好みの記憶は、承認UI、設定画面の一覧、ツール`remember_preference`、プロンプトへの注入、保存ファイル`partner_memory.json`を持つが、利用者に求められていない。どちらも設定、認証情報、権限、UIの面積を増やし、Partnerの経路を分岐させていた。

## 決定

- Jevの外部呼び出し、設定（`jev_enabled`、`jev_endpoint`、`jev_model`）、認証情報、Tauriコマンド（`save_jev_secret`、`delete_jev_secret`、`jev_secret_source`）、設定画面の行を廃止する。依頼の分類とSkillの選択は、選択中のプロバイダ（LLM）だけが行う。
- 好みの記憶を廃止する。ツール`remember_preference`、`RoutePlan.remember_preference`、プロンプトへの好みの注入、承認カード、設定画面の一覧、Tauriコマンド（`list_partner_memory`、`review_partner_memory`）を除く。
- `jev_router.rs`はPartnerのルーティング本体（`route_prompt`、`RoutePlan`、`ResponseMode`など）を持つため、ファイルは残す。Jev向けの処理だけを除く。ファイル名の変更は別の作業で行う。
- Tauriコマンドの廃止に合わせて、`permissions/desktop-commands.toml`、`capabilities/main.json`、`capability_lint`、自動化RPC（`automation.rs`の`dispatch`と`METHODS`）を同時に更新する。

## 互換性と残骸の削除

- 旧設定ファイルの`ai.jev_enabled`などは、読み込み時に無視し、次回の保存から除く（`AiSettings`は未知のフィールドを許す）。
- 起動時に一度だけ、設定ディレクトリの`partner_memory.json`（および書き込み途中の`partner_memory.*.tmp`）と、キーチェーンとセッションストアのJevキーを削除する。完了すると設定ディレクトリに印のファイル`.retired-partner-memory-jev-v1`を置き、以降の起動では何もしない。削除に失敗しても起動は止めず、標準エラーに理由を出し、印を置かずに次の起動で再試行する。開発用`.env`の`FLOAT_JEV_API_KEY`は変更しない。
- 受け入れスクリプト`scripts/ai_partner_accept.py`から`--jev-key-env`と`--no-jev`を除く。

## 影響

- ADR-0109の「JevによるSkill選択」、ADR-0110の「好みの記憶」と判定のJev経路、ADR-0127のJevの項は、この決定で廃止された。各文書に注記を加える。過去の報告書（`docs/reports/`）は当時の記録として変更しない。
