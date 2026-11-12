# 物理モデリング音源のUI統合

## 対象

`float.piano`、`float.epiano`、`float.pluck`、`float.strings`、`float.winds`、`float.brass`、`float.mallets`を、Synth・Drums・Samplerと同じ内蔵インストゥルメントとして表示する。

- `apps/desktop/src/builtinInstruments.ts`をフロントエンドの共有カタログとする。ブラウザー、トラック／ミキサーの楽器判定と表示名、分離エディター、Partnerのアクティビティ表示は同じタイトル対応を使う。
- カタログ上の名前と説明は、サポートする全16言語の辞書へ登録する。パラメーターとモデル名は従来の英語・日本語の物理音源辞書を使用し、他言語では英語へフォールバックする。
- backendのレジストリ、DSP、パラメーターID・値域、保存形式は変更しない。

## エディター

音源ごとの発音機構、共鳴体、胴／ピックアップ、表情、出力をグループ化する。グループは各DSPの公開`PARAMETERS`に対応する。未分類のパラメーターも「その他」へ表示する。Pluckは公開されているモデル・パームミュート・レベルのみを表示し、存在しない音色パラメーターは追加しない。

SVGはモデルとパラメーターの模式図であり、音声の測定値ではない。ハンマーの硬さ、ピックアップ距離、パームミュート、弓圧・位置、息、マウスピース圧、打撃位置などを反映する。出力メーターは既存の`useEditorMeters`による測定値を使う。

操作は既存の`DeviceController`経由でプレビューし、操作終了時に確定する。分離エディターのIPCは`preview_plugin_editor_parameter`と`set_plugin_editor_parameter`のまま。単位はDSPメタデータに従い、最大値が1秒以下の時間パラメーターは表示と数値入力の両方をmsへ変換する。

## 検証方法

```sh
cd apps/desktop
bun install --frozen-lockfile
bun run test
bun run build
FLOAT_UI_TEST_PORT=15427 node_modules/.bin/playwright test playwright/physical-editor.spec.ts --workers=1
```

`FLOAT_PHYSICAL_EVIDENCE`に保存先ディレクトリを指定すると、各音源の1280×800・390×800、light／darkのスクリーンショットを保存できる。狭幅では内部スクローラーの下部も別画像で保存する。

Vitestは7音源のカタログ分類、ローカライズされた名前・説明、置換コマンド、全パラメーターの表示、プレビュー／確定、模式図の追従、数値単位変換を検証する。Playwrightは実際のReact分離エディターを描画し、モデル切替、パラメーター編集、ラベルのはみ出し、広幅での全コントロールの収まりを検証する。Tauriの境界はfixtureで置き換えるため、これらを実機オーディオやネイティブWKWebViewの検証としては扱わない。
