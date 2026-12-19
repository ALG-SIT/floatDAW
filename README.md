<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/logo-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/readme/logo-light.png">
    <img alt="Float DAW" src="docs/readme/logo-light.png" width="360">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/ALG-SIT/floatDAW/actions/workflows/ci.yml"><img src="https://github.com/ALG-SIT/floatDAW/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/ALG-SIT/floatDAW/releases/latest"><img src="https://img.shields.io/github/v/release/ALG-SIT/floatDAW?style=flat&color=8f513d" alt="最新リリース"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-62666b?style=flat" alt="macOS | Windows">
  <img src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat" alt="License: Apache-2.0">
  <img src="https://img.shields.io/badge/plugins-VST3%20%7C%20AU%20%7C%20CLAP-62666b?style=flat" alt="VST3 | AU | CLAP">
</p>

<p align="center"><b>人とAIのためのDAW。AIがつくった曲を、音符1つから直せます。</b></p>

<p align="center">AIに頼むと、編集できる曲が返ってきます。手持ちのプラグインも、AIがそのまま使います。</p>

<p align="center">
  <a href="https://github.com/ALG-SIT/floatDAW/releases/latest"><img src="docs/readme/btn-download.png" height="56" alt="macOS・Windows版をダウンロード"></a>&nbsp;&nbsp;
  <a href="https://www.youtube.com/watch?v=D1Spg0MRX5E"><img src="docs/readme/btn-mv.png" height="56" alt="AIがつくった曲のMVを見る"></a>
</p>

<p align="center">
  <a href="#はじめる">はじめる</a> ·
  <a href="#使い方">使い方</a> ·
  <a href="#作例">作例</a> ·
  <a href="docs/installed_agent_guide.md">ヘッドレス操作</a> ·
  <a href="docs/README.md">ドキュメント</a> ·
  <a href="https://alg-sit.club">ALG</a>
</p>

<p align="center"><img src="docs/readme/hero.webp" width="800" alt="Float DAWの画面。58トラックの管弦楽曲を開いたまま右のAIパネルに「山場の金管をもう少し前に出して」と頼むと、AIが手順を示しながらミックスを調整し、結果を報告します（途中は早送り）"></p>

Float DAWは、人とAIが同じ編集操作で音楽をつくるデジタル・オーディオ・ワークステーション（DAW）です。AIに曲を頼むと、トラック、音符、音色、ミックスを編集できるプロジェクトとして返ってきます。「サビのベースを少し下げて」と頼めばその部分だけが変わり、自分で触って直すこともできます。

## 使い方

| 使い方 | できること | 始め方 |
| --- | --- | --- |
| **アプリ** | 画面で録音、作曲、ミックスをしながら、右のAIパネルに頼めます | [Releases](https://github.com/ALG-SIT/floatDAW/releases/latest)からmacOS版（`.dmg`）かWindows版のインストーラーを入れます |
| **自分のAIエージェント** | ふだん使っているCodexやClaudeをAIパネルにつなぎ、自分のアカウントで作曲・編曲・ミックスを頼めます | [ACP Partnerガイド](docs/ai/acp_partner_guide.md) |
| **ヘッドレス** | アプリの画面を開かずに、コマンドやスクリプトから曲を読み、編集し、書き出せます | アプリに同梱の`floatctl`。[操作ガイド](docs/installed_agent_guide.md) |

AIは人と同じ操作を使うので、DAWの機能をすべて使えます。手持ちのVST3・AU・CLAPプラグインも、AIが選んでパラメータまで動かします。

<table>
<tr><td align="center" valign="bottom"><img src="docs/readme/tile-ai.png" width="380" alt="AIパネル。依頼に対して、AIが3つの手順と進み具合を示しています"><br><b>AIパネルに頼む</b></td><td align="center" valign="bottom"><img src="docs/readme/tile-piano.png" width="380" alt="ピアノロール。バイオリンの音符が鍵盤に沿って並んでいます"><br><b>音符を1つずつ直す</b></td></tr>
<tr><td align="center" valign="bottom"><img src="docs/readme/tile-mixer.png" width="380" alt="ミキサー。弦楽器のトラックごとに音源、センド、フェーダーが並んでいます"><br><b>音色とミックスを整える</b></td><td align="center" valign="bottom"><img src="docs/readme/tile-headless.png" width="380" alt="ターミナル。floatctlで曲を開き、58トラック、テンポ66を読み取っています"><br><b>画面なしでも動かせる</b></td></tr>
</table>

## 作例

<p align="center"><a href="https://www.youtube.com/watch?v=D1Spg0MRX5E"><img src="https://i.ytimg.com/vi/D1Spg0MRX5E/maxresdefault.jpg" width="640" alt="【MV】近日点 — Perihelion【Claude Fable 5.2】"></a></p>

**近日点 — Perihelion**（58トラック、4,203音符、4:08）は、Claude Fable 5.2に「外部プラグインを使った本格的な曲を」と頼み、作曲から音色選び、ミックス、書き出しまでをFloat DAWの上で任せた管弦楽曲です。上の画像からMVを再生できます。

## はじめる

1. [Releases](https://github.com/ALG-SIT/floatDAW/releases/latest)からアプリを入れて起動します。
2. 右のAIパネルでモデルを選びます。手元のPCで動くモデル、クラウドのモデル、自分のCodexやClaudeから選べます。
3. やりたいことをそのまま頼みます。

```text
Lo-fiのビートを1曲つくって。テンポは80くらい、ベースは控えめに。
```

AIは進め方をパネルに示しながらトラックを並べ、音を聴いて確かめます。気に入らない部分は言葉で頼み直すか、自分で直します。

## 主な機能

- オーディオとMIDIをタイムラインに並べ、ピアノロールで音符、ベロシティ、MIDI CC、ピッチベンドを直せます。
- オーディオとMIDIを録音し、ループ再生、テンポ、拍子、構成マーカーで曲の流れを組み立てられます。
- 内蔵の音源、サンプラー、ドラム音源、エフェクトのほか、手持ちのVST3・CLAPプラグインを使えます。macOSではAUプラグインも使えます。
- ミキサー、バス、センド、オートメーションで音量、定位、エフェクトを整えられます。
- 曲は音声ファイルに書き出せます。プロジェクトは1つの`.floatproj`ファイルに保存するので、いつでも続きから再開できます。

![ピアノロール。管弦楽曲のバイオリンの音符を、鍵盤と音符の長さで表示しています](docs/images/piano-roll.png)

## AIとの共同制作

AIパネルに頼むと、AIは計画と進み具合を示しながらプロジェクトを直接編集します。編集が終わると、AIは曲の構造と音を確かめてから結果を報告します。AIが変えたリージョンには光の波が流れ、追加した音符は小さく跳ねてグリッドに収まるので、どこが変わったかを目で追えます。AIの編集も人の編集と同じ履歴に残り、気に入らなければUndoで戻せます。

「いくつか案を出して」と頼むと、AIは編集の候補をプロジェクトとは別に保存します。候補を比べて、気に入ったものだけを取り込めます。

AIパネルでは内蔵のAIパートナーのほか、自分のアカウントのCodexやClaudeに切り替えて使えます。CodexやClaudeはACPでつながり、ログインと利用料金はそれぞれのサービス側で扱います。モデルは手元のPCで動くローカルモデルとクラウドのモデルから選べます。クラウドのモデルを選ぶと、依頼の内容と、処理に必要なプロジェクトの情報がそのプロバイダに送られます。

外部のAIエージェントもMCP、認証付きHTTP、`floatctl`から同じ制作APIを使えます。詳しくは[共通制作Agentガイド](docs/ai/shared_production_guide.md)と[インストール済みアプリの操作ガイド](docs/installed_agent_guide.md)をご覧ください。

## ソースから起動する

```sh
git clone https://github.com/ALG-SIT/floatDAW.git
cd floatDAW/apps/desktop
bun install --frozen-lockfile
bun run tauri dev
```

ビルドにはRust、Bun、Node.js 22と、OSに応じたTauriのビルド環境が必要です。Rustのバージョンは`rust-toolchain.toml`で決めてあり、rustupが自動で選びます。セットアップ、配布ビルド、テストは[開発ガイド](docs/development.md)に、Windowsでのビルドは[Windowsビルドガイド](docs/windows_build.md)にまとめています。

## 設計

RustのオーディオエンジンとTauri 2、React / TypeScriptのUIでできています。人は画面から、AIは制作APIから操作しますが、どちらの編集も共通の`Command`として`CommandBus`を通ります。そのため、誰が編集しても同じプロジェクトを読み、同じ履歴から取り消せます。

```mermaid
flowchart LR
    Human[人間のUI操作] --> Command[共通のCommand]
    Agent[AIの制作API] --> Command
    Command --> Bus[CommandBus<br/>検証・権限確認]
    Bus --> Project[プロジェクトと履歴]
    Project --> Audio[音声エンジン]
    Project --> UI[UIの表示]
```

設計の詳細と設計判断の記録（ADR）は[ドキュメント一覧](docs/README.md)から読めます。開発に参加する方は[CONTRIBUTING.md](CONTRIBUTING.md)と[AGENTS.md](AGENTS.md)をご覧ください。

## ライセンス

コードとデモ曲は[Apache-2.0](LICENSE)で配布しています。同梱のドラム・楽器サンプルはCC0の素材から作りました（[同梱の音素材](apps/desktop/src-tauri/factory/README.md)）。第三者のライセンス表記は[`apps/desktop/public/third-party-notices/`](apps/desktop/public/third-party-notices)とアプリ同梱の文書にあります。脆弱性の報告は[SECURITY.md](SECURITY.md)をご覧ください。
