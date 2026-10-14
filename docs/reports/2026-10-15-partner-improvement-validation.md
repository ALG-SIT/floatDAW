# Partnerの編集と応答表示の検証

## 変更の内容

PartnerにプロジェクトのBPM、拍子、トラック名と種類、選択トラック名を渡す。編集に使うCommandとAgent APIの正確な引数は、初期ツールからスキーマを取得できる。日本語のツール検索には、テンポや録音などに対応する英語の検索語を加える。

MIDIトラックの要約には音域と使われている音名を含める。`write_notes`はmodeを省略すると追記する。Master、master bus、マスターはマスタートラックの別名として解決する。Masterがない場合は作成に使うCommandを返す。

思考だけで出力上限に達した場合は、そのrunの以後の要求で思考を無効にして再試行する。途中で止まった返答には、適用済みの編集と計画の完了工程数を添える。好みの重複は本文と適用範囲の両方を照合する。

チャットと入力欄を一枚のシートとして表示し、表、順序リスト、コード識別子を表示する。表のセル内のパイプと、見出しの音名に含まれるシャープ記号を保持する。

## 回帰テスト

追加したテストは次の条件を検査する。

- 思考トークン8191、出力上限8192、呼び出しなしの応答に続く要求で、思考の指定がtrueからfalseに変わる。
- 1件の編集後にモデル呼び出しが失敗すると、`Partial`の返答に適用済み編集1件と計画1/2工程の完了を含める。
- 同じ好みの本文をglobal、曲A、曲Bで別々に保存し、同じ範囲内の重複だけを拒否する。
- プロンプトに載せるドラム番号を `float_dsp::drum_pad_note` と照合する。Commandの引数例をCoreの型でデシリアライズする。
- Markdown表のエスケープしたパイプとコード内のパイプを同じセルに保持する。見出しのC#とF#を保持する。

## 実バックエンド

2026-10-15、macOSのこのcheckoutでビルドしたdebugバイナリを使い、検証専用の設定ディレクトリとプロジェクトで実行した。NullBackendを48 kHzで動かした。

```bash
cargo build -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins
scripts/agent_accept.sh --work "$PWD/tmp/partner-improvement-validation/agent-accept" --keep
scripts/plugin_degrade_matrix.sh --work "$PWD/tmp/partner-improvement-validation/plugin-degrade" --keep
```

| 検査 | 結果 |
| --- | --- |
| マスター出力のcapture | 48 kHz、2ch、48640 frames |
| peak / rms | 0.5 / 0.35354 |
| dropped_samples / non_finite / 不連続 | 0 / 0 / 0 |
| プラグイン欠如 | none、clap、vst3、au、allと各形式の15通り成功 |
| mode省略での追記 | 既存1ノートを残し、G2を加えて2ノート |
| MIDIの要約 | 音域C2–G2、pitch_classesはCとG |
| Master不在 | 認証付きloopback HTTPの `agent_call(inspect_track)` が作成のヒントを返す |
| Masterの別名 | Main OutをMaster、master bus、マスターで取得 |
| Masterのエフェクト | `add_effect`でFloat Limiterを追加 |
| 最終状態 | revision 4、2トラック、ノート2件 |

編集は `floatctl --project P agent_call '{"method":"…","params":{…}}'` で実行した。`create_midi_part`でBassを作り、modeを省略した `write_notes` を呼び、`read_notes`と`project_summary`で内容を照合した。Masterは `apply_batch` の `add_track` で作成した。

実UIは同じプロジェクトを `floatctl launch --project P --no-audio --http-port 0 --wait` で開き、次のコマンドで検査した。

```bash
# apps/desktopで実行
npm run floatui -- --project ../../tmp/partner-improvement-validation/live/project4.floatproj --port 1437 open
npm run floatui -- --project ../../tmp/partner-improvement-validation/live/project4.floatproj --port 1437 snapshot
npm run floatui -- --project ../../tmp/partner-improvement-validation/live/project4.floatproj --port 1437 screenshot ../../tmp/partner-improvement-validation/live/ui.png
```

UIと `floatctl state` のrevision、トラックID、名前、種類が一致した。UIエラーは0だった。実UI画像は `tmp/partner-improvement-validation/live/ui.png` に保存した。

Partner表示の代表画像はPlaywrightの `apps/desktop/test-results/` にある。`partner-long-reply.png`、`partner-sidebar-1280x800.png`、`partner-turn-work.png`、`partner-magic-arrival.png`を確認した。CIの `agent-acceptance` artifactはこれらの画像を保存する。

## 品質ゲート

| コマンド | 結果 |
| --- | --- |
| `cargo test --workspace` | 成功（Python依存を入れたvenvをPATHへ追加） |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test -p float-desktop --lib partner` | 138 passed、1 ignored |
| `cargo test -p float-desktop --lib agent_music_operations` | 37 passed |
| `cargo test -p float-tools` | 成功 |
| `cargo test -p float-engine --test golden_render_0082` | 3 passed |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 1 passed |
| `npm run e2e:build`、`npm run e2e` | macOS WKWebView、2 spec・6 tests passed |
| `training_venv/bin/pip install -r training/requirements.txt` | 成功 |
| `training_venv/bin/python -m pytest training` | 11 passed、1 skipped |
| `npm ci`、`npm test`、`npm run build` | 成功。Vitest 784 passed、sidecar 11 passed |
| PartnerとworkspaceのPlaywright 3 spec | 19 passed |

生の検証ログは `tmp/partner-improvement-validation/` に保存した。

## 確認範囲

思考枯渇の回復とPartialの返答はScriptedProviderで検査した。実モデルへの依頼は行っていない。外部プラグインの検査は欠如時の動作を対象にした。

PR #43の初回GitHub Actions run `38654806646` は、アカウントの支払い失敗または利用上限により全6ジョブが起動前に失敗した。PRをDraftのまま維持し、Actions成功後にCopilotレビューとマージを行う。
