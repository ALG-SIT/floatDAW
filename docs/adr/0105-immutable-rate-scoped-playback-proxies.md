# ADR-0105: サンプル レートごとに再生proxyを分けて公開する

- 状態: 採用
- 日付: 2026-10-04

## 背景

テンプレートから作成したプロジェクトにはUUID名のWAV proxyがある。従来のレート変換は`-{old_rate}.wav`の参照だけを変更した。そのため48 kHz プロジェクトを96 kHz設定で開くと、保存済み48 kHz参照先を96 kHz dataで上書きした。再起動時のレート不一致に加え、offline analysisが同じファイルをmmapしている間のtruncateによってmacOSでSIGBUSが起きた。

## 決定

- `Project::resample`は全mediaを別のrate-scoped proxy referenceへ切り替える。検証済み64文字hex ハッシュをbasenameにする。不透明なハッシュは`MediaId`へ代替処理する。現在のreferenceと同じ名前になる場合は別名を選ぶ。
- `EngineService`は変換後バッファーとグラフを先に構築する。同じディレクトリの一時ファイルへ完全なFloat32 WAVを書き、renameで公開する。参照中のファイルを直接truncateしない。
- Proxy公開の成功後にCommandBusでレート変更をコミットし、グラフを差し替える。保存前の`project.json`と旧proxyは元レートで開ける。
- 読み込み時にレート、正のframe count、RIFF/data境界を確認する。有効なFloat32はmmapし、対応PCMはresident decodeする。
- 既存プロキシが不正なら、保存済みBLAKE3と一致するオリジナルだけを再デコード・再サンプリングし、プロキシを置き換える。オリジナルとプロジェクトのメタデータは変更しない。オリジナルがない場合、またはハッシュが一致しない場合は型付きエラーで停止する。プロキシ自体が欠落した場合は、従来どおり無音に置き換える。

## 理由

保存済みレートのproxyを別レートのdataで上書きせず、新しいproxyを完成させてからreferenceを切り替えれば、mmap中のファイルを壊さず安全にレート変更できる。

## 影響と制約

スキーマ変更はない。派生proxyはnon-RT側で置換するため、既存mmap readerは旧inodeを保持できる。レート変更は既存のUndo reset境界を維持する。複数proxyの公開途中でI/Oが失敗すると、live プロジェクトと保存済みreferenceは変わらないが、参照されない新cacheが残る場合がある。既存ファイルをin-placeで修復する方式はmmap安全性のため採用しない。

## 検証

再現条件と実行結果は[開発レポート](../reports/2026-10-04-demo-rate-proxy-startup.md)に記録する。
