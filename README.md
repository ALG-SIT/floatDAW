# Float DAW

[![CI](https://github.com/maluyuu/floatAIDAW/actions/workflows/ci.yml/badge.svg)](https://github.com/maluyuu/floatAIDAW/actions/workflows/ci.yml)

Float DAWは、人間とAIが同じ編集操作を使って音楽を制作するデジタル・オーディオ・ワークステーションである。録音、オーディオ編集、MIDIの作曲、音色選び、ミックス、書き出しを一つのプロジェクトで行う。

![Float DAWの全体画面。曲の構成と色分けされたMIDIトラックをタイムラインに表示する](docs/images/workspace.png)

[音楽制作](#音楽制作) · [AIとの共同制作](#aiとの共同制作) · [保存と再生](#保存と再生) · [起動](#起動) · [設計と開発](#設計と開発)

人間は画面から、AIは制作APIから操作する。どちらの変更も共通の`Command`として扱い、`CommandBus`が検証、差分の生成、権限の確認、反映、履歴を管理する。誰が編集しても、同じプロジェクトを読み、同じ変更を取り消せる。

## 音楽制作

- オーディオとMIDIをタイムラインで編集し、ピアノロールで音符、ベロシティ、MIDI CC、ピッチベンドを調整する。
- オーディオとMIDIを録音し、ループ再生、テンポ、拍子、構成マーカーで曲の流れを組み立てる。
- 内蔵音源、サンプラー、エフェクトと、CLAP・VST3・AUのプラグインを使う。AUはmacOSで扱う。
- ミキサー、バス、センド、オートメーションで音量、定位、エフェクトを調整する。
- 音声をレンダリングして書き出し、保存したプロジェクトから制作を再開する。

プラグインの利用には、そのプラグインのインストールと対応するバックエンドが必要である。機能ごとの実装と検証資料は[機能と設計の一覧](docs/current_implementation_status.md)にまとめている。

### MIDIの作曲

ピアノロールでは、選択したクリップの音符を鍵盤に沿って編集する。音符の位置と長さを調整し、ベロシティやCC、ピッチベンドの編集へ切り替えられる。

選択した音符は、1/1から1/64までの音価と三連符を基準にクオンタイズできる。強さ、スウィング、音符の終端を対象に含めるかを設定でき、設定は次回も保持される。タイムラインでは選択したMIDIリージョンのメニューから同じ設定を適用できる。MIDIトラックのインスペクターでは、ピッチベンドの範囲を1〜24半音に設定する。既定値は2半音である。

既存のプロジェクトはピッチベンド範囲を2半音として読み込む。保存後はschema 11となり、schema 10までに対応した旧版では開けない。

![ピアノロール。Lofi Keysの和音を鍵盤と音符の長さで表示する](docs/images/piano-roll.png)

### 音色とミックス

ミキサーでは、各トラックの音源、音量、定位、ミュート、ソロ、センドをまとめて操作する。タイムラインと同じ画面で、曲の構成を見ながらバランスを調整できる。

![ミキサー。ドラム、ベース、鍵盤、シンセの音源とフェーダーを並べて表示する](docs/images/mixer.png)

## AIとの共同制作

AI Partnerと外部の制作Agentは、共通の制作APIとSkillsを使う。Skillsは作曲、編曲、音色選び、音声評価、ミックス、納品の手順を示す。Agentはプロジェクトの状態と利用可能な操作を取得し、必要な区間をレンダリングして、変更前後を比べられる。

AI Partnerは、依頼された通常の編集をプロジェクトへ反映し、変更後に構造と音声を検証する。複数の工程では計画、現在の作業、判断の短い要約をチャットに表示する。確定したAI編集には、リージョンとMIDIノートの演出を付ける。詳しい設計は[AI Partnerの制作体験](docs/design/0111_partner_experience.md)を参照する。

提案や比較を依頼した場合は、編集候補をDraftや制作ブランチに保存する。制作ブランチでは目的ごとに変更をまとめ、依存する変更を含めて一部を採用できる。プロジェクトへ反映する際は現在のrevision（変更番号）を検査し、古い状態を前提にした変更を拒否する。複数操作のBatchは、検証と権限確認をすべて通過した場合に一括で反映する。

内部Partner、外部MCP、ヘッドレス操作の権限は、認証された利用者やAgentに付与する。`ReadOnly`は読み取り、`ProposeOnly`は候補作成、`ExecuteSafe`は許可された編集の反映に使う。破壊的な変更には、対象revisionと変更内容に結びついた一回限りの明示承認が必要である。モデルの回答だけで権限や承認を追加しない。

Partner画面では、内蔵Partnerと、自分のアカウントのCodex・Claude Agentを切り替えて使える。外部エージェントはACPで接続し、認証と課金をエージェント側で管理する。接続の手順は[ACP Partnerガイド](docs/ai/acp_partner_guide.md)を参照する。

AI Providerはローカルモデルとクラウドモデルに対応し、クラウドへ情報を送る経路では利用者の同意を確認する。制作APIはMCP stdio、認証付きHTTP、`floatctl`から利用できる。操作方法は[共通制作Agentガイド](docs/ai/shared_production_guide.md)と[インストール済みアプリの操作ガイド](docs/installed_agent_guide.md)を参照する。

## 保存と再生

画面で新規作成するプロジェクトは、全OSで単一ファイルの`.floatproj`として保存する。編集時は作業コピーを使い、明示保存で一つのファイルにまとめる。旧ディレクトリ形式も開いて保存でき、「単一ファイル形式のコピーを保存」で移行できる。ヘッドレスで存在しないパスを指定する新規作成は、検証用のディレクトリ形式を使う。

プロジェクトの現在状態、メディア、プラグインの状態を保存し、履歴とUndoを管理する。音声エンジンでは、リアルタイムのコールバックにメモリ確保、ロック、ファイル操作、待機処理を置かず、再生グラフの構築と回収を別のスレッドで行う。

## 起動

ソースから開発用アプリを起動する。

```sh
git clone https://github.com/maluyuu/floatAIDAW.git
cd floatAIDAW/apps/desktop
bun install --frozen-lockfile
bun run tauri dev
```

Rustは`rust-toolchain.toml`で指定した1.97.0をrustupで自動選択する。Bun 1.4.4、Node.js 22（NodeスクリプトとACP用npm）と、OSに応じたTauriのビルド環境を使う。セットアップ、配布ビルド、テストは[開発ガイド](docs/development.md)にまとめている。Windowsの梱包は[Windowsビルドガイド](docs/windows_build.md)を参照する。

## 設計と開発

RustのオーディオエンジンとTauri 2、React / TypeScriptのUIで構成する。UI、制作API、永続化、プラグインホストの責務を分け、編集は共通のCommandBusへ集約する。

```mermaid
flowchart LR
    Human[人間のUI操作] --> Command[共通のCommand]
    Agent[AIの制作API] --> Command
    Command --> Bus[CommandBus<br/>検証・権限確認]
    Bus --> Project[プロジェクトと履歴]
    Project --> Audio[音声エンジン]
    Project --> UI[UIの表示]
```

[文書一覧](docs/README.md)から、現在の設計、操作ガイド、設計判断（ADR）、検証資料を参照できる。共同開発の境界と品質ゲートは[AGENTS.md](AGENTS.md)に定めている。
