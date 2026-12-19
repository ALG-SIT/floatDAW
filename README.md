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

<p align="center"><b>人とAIのためのDAW。AIがつくった曲を、音符1つから直せる。</b></p>

<p align="center">AIに頼むと、編集できる曲が返ってくる。手持ちのプラグインも、AIがそのまま使う。</p>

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

<p align="center"><img src="docs/readme/hero.webp" width="800" alt="Float DAWの画面。58トラックの管弦楽曲を開いたまま右のAIパネルに「山場の金管をもう少し前に出して」と頼むと、AIが手順を示しながらミックスを調整して結果を報告する（途中は早送り）"></p>

Float DAWは、人とAIが同じ編集操作で音楽をつくるデジタル・オーディオ・ワークステーションである。AIに曲を頼むと、トラック、音符、音色、ミックスが編集できるプロジェクトとして並ぶ。「サビのベースを少し下げて」と頼めばその部分だけが変わり、自分で触って直すこともできる。

## 使い方

| 使い方 | できること | 始め方 |
| --- | --- | --- |
| **アプリ** | 画面で録音、作曲、ミックスをしながら、右のAIパネルに頼む | [Releases](https://github.com/ALG-SIT/floatDAW/releases/latest)からmacOS版（`.dmg`）かWindows版のインストーラーを入れる |
| **自分のAIエージェント** | ふだん使っているCodexやClaudeをAIパネルにつなぎ、自分のアカウントで作曲・編曲・ミックスを頼む | [ACP Partnerガイド](docs/ai/acp_partner_guide.md) |
| **ヘッドレス** | アプリの画面を開かずに、コマンドやスクリプトから曲を読み、編集し、書き出す | アプリに同梱の`floatctl`。[操作ガイド](docs/installed_agent_guide.md) |

AIは人と同じ操作を使うので、DAWの機能をすべて使える。手持ちのVST3・AU・CLAPプラグインも、AIが選んでパラメータまで動かす。

<table>
<tr><td align="center" valign="bottom"><img src="docs/readme/tile-ai.png" width="380" alt="AIパネル。依頼に対して、AIが3つの手順と進み具合を示している"><br><b>AIパネルに頼む</b></td><td align="center" valign="bottom"><img src="docs/readme/tile-piano.png" width="380" alt="ピアノロール。バイオリンの音符が鍵盤に沿って並んでいる"><br><b>音符を1つずつ直す</b></td></tr>
<tr><td align="center" valign="bottom"><img src="docs/readme/tile-mixer.png" width="380" alt="ミキサー。弦楽器のトラックごとに音源、センド、フェーダーが並んでいる"><br><b>音色とミックスを整える</b></td><td align="center" valign="bottom"><img src="docs/readme/tile-headless.png" width="380" alt="ターミナル。floatctlで曲を開き、58トラック、テンポ66を読み取っている"><br><b>画面なしでも動かせる</b></td></tr>
</table>

## 作例

<p align="center"><a href="https://www.youtube.com/watch?v=D1Spg0MRX5E"><img src="https://i.ytimg.com/vi/D1Spg0MRX5E/maxresdefault.jpg" width="640" alt="【MV】近日点 — Perihelion【Claude Fable 5.2】"></a></p>

**近日点 — Perihelion**（58トラック、4,203音符、4:08）。Claude Fable 5.2に「外部プラグインを使った本格的な曲を」と頼み、作曲から音色選び、ミックス、書き出しまでをFloat DAWの上で任せた管弦楽曲である。上の画像からMVを再生できる。

## はじめる

1. [Releases](https://github.com/ALG-SIT/floatDAW/releases/latest)からアプリを入れて起動する。
2. 右のAIパネルでモデルを選ぶ。手元のPCで動くモデル、クラウドのモデル、自分のCodexやClaudeから選べる。
3. やりたいことをそのまま頼む。

```text
Lo-fiのビートを1曲つくって。テンポは80くらい、ベースは控えめに。
```

AIは進め方をパネルに示しながらトラックを並べ、音を聴いて確かめる。気に入らない部分は言葉で頼み直すか、自分で直す。

## 音楽制作

- オーディオとMIDIをタイムラインで編集し、ピアノロールで音符、ベロシティ、MIDI CC、ピッチベンドを調整する。
- オーディオとMIDIを録音し、ループ再生、テンポ、拍子、構成マーカーで曲の流れを組み立てる。
- ループ一覧で「テンポを合わせる」をオンにしてドラッグすると、BPMが分かるループを置き先のテンポに合わせられる。塗りは配置後の長さ、点線は元の長さを示す。
- 内蔵音源、サンプラー、エフェクトと、CLAP・VST3・AUのプラグインを使う。AUはmacOSで扱う。
- Float Drumsでは、パッドごとのピークを見ながら、ミュートやキット内ソロを切り替えられる。直下のパターンは、そのトラックのMIDIを再生位置から2小節分表示し、対象クリップをピアノロールで開ける。
- ミキサー、バス、センド、オートメーションで音量、定位、エフェクトを調整する。
- 音声をレンダリングして書き出し、保存したプロジェクトから制作を再開する。

プラグインの利用には、そのプラグインのインストールと対応するバックエンドが必要である。機能ごとの実装と検証資料は[機能と設計の一覧](docs/current_implementation_status.md)にまとめている。

### MIDIの作曲

クリップの右端の上半分をドラッグすると、フレーズを繰り返せる。最後の繰り返しは途中で止めてもよい。右端の下半分と左端全体では長さだけを変える。操作の記号はポインターを合わせた場所にだけ現れ、ドラッグ中に上下を移動しても操作は切り替わらない。曲の一部を繰り返し再生するには、Shiftを押しながらルーラーをドラッグして範囲を指定する。

通常の短縮で隠した音は、端を戻すと再び現れる。素材の外まで延ばした場合、MIDIでは空白ができ、オーディオでは素材の端で止まる。反復したMIDIの一部を個別に編集してから端を動かすと、隠した反復も含めて独立したイベントとして扱う。以前のバージョンで既に切り捨てて保存した音は復元できない。保存形式はバージョン14。旧版でも作業を続ける場合は、元の曲を残して別名で保存する。

トラックの見出しを右クリックすると、設定だけを複製するか、クリップを含めて複製するかを選べる。複製したクリップは元のトラックとは別に編集できる。

タイムラインのリージョン領域をクリックして `⌘A`／`Ctrl+A` を押すと、画面外や折りたたんだトラックを含め、全トラックのリージョンを選択する。トラック見出し、ピアノロール、文字入力欄にフォーカスがあるときは、各領域の全選択が働く。

タイムラインのクリップを右クリックすると、コピー、分割、削除、ミュート、色、逆再生を操作できる。拍基準で標準設定のMIDIクリップを同じトラックで2つ以上選ぶと、「MIDIリージョンを結合」で各トラックの選択範囲を一つのクリップにまとめる。元のクリップが持つノートとMIDIイベントを表示範囲外も含めて保持し、クリップ間の空白も残す。結合は承認なしで反映し、Undoで元のクリップを復元できる。

音声クリップは結合せず、同じトラックの音声をまとめるときは「コンソリデート」を使う。重なった音声クリップにはコンテキストメニューからクロスフェードを設定できる。

ピアノロールでは、選択したクリップの音符を鍵盤に沿って編集する。音符の位置と長さを調整し、ベロシティやCC、ピッチベンドの編集へ切り替えられる。

- `V` で選択、`D` で鉛筆に切り替える。スナップを切るにはグリッドから「オフ」を選ぶ。ベロシティとCC・ベンドは同時には開かず、開いている方をもう一度押すと閉じる。
- `⌘`／`Ctrl` を押しながらホイールを回すか、トラックパッドでピンチすると横にズームする。縦は `⌥`／`Alt`＋ホイールでズームする。
- クオンタイズボタンの本体または `Q` で、選択した音符に現在の設定を適用する。右の矢印からグリッド、強さ、スウィング、終端の設定を変更できる。
- 音符の右クリックメニューから、移調、ヒューマナイズ、レガート、複製、削除を実行できる。キーボード操作はショートカット一覧の「ピアノロール」にまとまっている。

選択した音符は、1/1から1/64までの音価と三連符を基準にクオンタイズできる。強さ、スウィング、音符の終端を対象に含めるかを設定でき、設定は次回も保持される。タイムラインでは選択したMIDIリージョンのメニューから同じ設定を適用できる。

MIDIトラックのインスペクターで「入出力」を開くと、「MIDI」節の「ピッチベンドの幅」を1〜24半音に設定できる。既定値は2半音である。

ピッチベンド範囲を持たない旧プロジェクトは、範囲を2半音として読み込む。保存後はschema 12となり、schema 11までに対応した旧版では開けない。

![ピアノロール。管弦楽曲のバイオリンの音符を、鍵盤と音符の長さで表示する](docs/images/piano-roll.png)

### 音色とミックス

ミキサーでは、各トラックの音源、音量、定位、ミュート、ソロ、センドをまとめて操作する。タイムラインと同じ画面で、曲の構成を見ながらバランスを調整できる。

![ミキサー。弦楽器のトラックごとに音源、エフェクト、センド、フェーダーを並べて表示する](docs/images/mixer.png)

## AIとの共同制作

AI Partnerと外部の制作Agentは、共通の制作APIとSkillsを使う。Skillsは作曲、編曲、音色選び、音声評価、ミックス、納品の手順を示す。Agentはプロジェクトの状態と利用可能な操作を取得し、必要な区間をレンダリングして、変更前後を比べられる。

AI Partnerは、依頼された通常の編集をプロジェクトへ反映し、変更後に構造と音声を検証する。複数の工程では計画、現在の作業、判断の短い要約をチャットに表示する。確定したAI編集には、リージョンとMIDIノートの演出を付ける。詳しい設計は[AI Partnerの制作体験](docs/design/0111_partner_experience.md)を参照する。

提案や比較を依頼した場合は、編集候補をDraftや制作ブランチに保存する。制作ブランチでは目的ごとに変更をまとめ、依存する変更を含めて一部を採用できる。プロジェクトへ反映する際は現在のrevision（変更番号）を検査し、古い状態を前提にした変更を拒否する。複数操作のBatchは、検証と権限確認をすべて通過した場合に一括で反映する。

内部Partner、外部MCP、ヘッドレス操作の権限は、認証された利用者やAgentに付与する。`ReadOnly`は読み取り、`ProposeOnly`は候補作成、`ExecuteSafe`は許可された編集の反映に使う。楽器の差し替えやトラックの削除など、Undoで戻せる編集は承認なしで反映する。対象revisionと変更内容に結びついた一回限りの明示承認は、Undoで戻せない操作に限る（[ADR-0132](docs/adr/0132-reversible-edits-need-no-approval.md)）。モデルの回答だけで権限や承認を追加しない。

Partner画面では、内蔵Partnerと、自分のアカウントのCodex・Claude Agentを切り替えて使える。外部エージェントはACPで接続し、認証と課金をエージェント側で管理する。接続の手順は[ACP Partnerガイド](docs/ai/acp_partner_guide.md)を参照する。

AIパートナーはローカルモデルとクラウドモデルに対応する。クラウドのプロバイダを選んで送信すると、依頼と処理に必要な情報がそのプロバイダに送られる。別の送信同意は不要。制作APIはMCP stdio、認証付きHTTP、`floatctl`から利用できる。操作方法は[共通制作Agentガイド](docs/ai/shared_production_guide.md)と[インストール済みアプリの操作ガイド](docs/installed_agent_guide.md)を参照する。

## 保存と再生

画面で新規作成するプロジェクトは、全OSで単一ファイルの`.floatproj`として保存する。編集時は作業コピーを使い、明示保存で一つのファイルにまとめる。旧ディレクトリ形式も開いて保存でき、「単一ファイル形式のコピーを保存」で移行できる。ヘッドレスで存在しないパスを指定する新規作成は、検証用のディレクトリ形式を使う。

プロジェクトを開いたまま閉じる・終了する場合は、未保存の変更を確認する。保存の完了、または明示的な破棄を確認してから終了し、保存に失敗した場合やキャンセルした場合は編集を続ける。

macOSでプロジェクトを開いたままログアウトやシャットダウンを要求すると、終了確認のためOSの操作を一度中止する。アプリが終了した後に、ログアウトやシャットダウンを再実行する。

プロジェクトの現在状態、メディア、プラグインの状態を保存し、履歴とUndoを管理する。音声エンジンでは、リアルタイムのコールバックにメモリ確保、ロック、ファイル操作、待機処理を置かず、再生グラフの構築と回収を別のスレッドで行う。

## ソースから起動する

開発用のアプリをソースから起動する。

```sh
git clone https://github.com/ALG-SIT/floatDAW.git
cd floatDAW/apps/desktop
bun install --frozen-lockfile
bun run tauri dev
```

Rustは`rust-toolchain.toml`で指定した1.97.0をrustupで自動選択する。Bun 1.4.4、Node.js 22（Nodeスクリプト用。ACP接続ではNode.jsが無ければアプリが自動で用意する）と、OSに応じたTauriのビルド環境を使う。セットアップ、配布ビルド、テストは[開発ガイド](docs/development.md)にまとめている。Windowsの梱包は[Windowsビルドガイド](docs/windows_build.md)を参照する。

## 設計と開発

RustのオーディオエンジンとTauri 2、React / TypeScriptのUIで構成する。UI、制作API、永続化、プラグインホストの責務を分け、編集は共通のCommandBusへ集約する。

人間は画面から、AIは制作APIから操作する。どちらの変更も共通の`Command`として扱い、`CommandBus`が検証、差分の生成、権限の確認、反映、履歴を管理する。誰が編集しても、同じプロジェクトを読み、同じ変更を取り消せる。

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

## ライセンス

コードとデモ曲は[Apache-2.0](LICENSE)で配布する。同梱のドラム・楽器サンプルはCC0の素材から作った（[同梱の音素材](apps/desktop/src-tauri/factory/README.md)）。第三者のライセンス表記は[`apps/desktop/public/third-party-notices/`](apps/desktop/public/third-party-notices)と、アプリに同梱する`third-party`の文書にある。貢献の方法は[CONTRIBUTING.md](CONTRIBUTING.md)、脆弱性の報告は[SECURITY.md](SECURITY.md)に書いている。
