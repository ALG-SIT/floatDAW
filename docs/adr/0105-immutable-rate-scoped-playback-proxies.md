# ADR-0105: サンプルレート変更時の再生proxyを分離して公開する

Status: Accepted (2026-10-04)

## 背景

テンプレートから作成したプロジェクトにはUUID名のWAV proxyがある。従来のレート変換は`-{old_rate}.wav`の参照だけを変更したため、48 kHzプロジェクトを96 kHz設定で開くと、保存済み48 kHz参照先を96 kHzデータで上書きした。再起動時にrate不一致となるだけでなく、オフライン解析が同じファイルをmmapしている間のtruncateはmacOSでSIGBUSを起こした。

## 決定

- `Project::resample`はすべてのmediaを別のrate-scoped proxy参照へ切り替える。検証済み64文字hexハッシュをbasenameとし、不透明なhashはMediaIdへフォールバックする。現在の参照先と同じなら別名を選ぶ。
- EngineServiceは変換済みbufferとgraphを先に構築し、同じディレクトリの一時ファイルへ完全なFloat32 WAVを書いてからrenameで公開する。参照先の直接truncateを禁止する。
- proxyの公開が成功してからCommandBusのrate変更をcommitし、graphを差し替える。保存前の`project.json`と旧proxyは元のrateで開ける。
- 読み込み時はrate、正のframe数、RIFF/data境界を確認する。有効なFloat32はmmap、対応PCMはresident decodeを維持する。
- 存在するproxyが不正な場合、保存済みBLAKE3と一致するoriginalだけを再decode/resampleし、proxyをatomic replacementする。originalとproject metadataは変更しない。元音声なし・hash不一致は型付きerrorで停止する。proxy自体が欠けた場合の既存silence fallbackは変更しない。

## 影響と制約

schema変更はない。派生proxyの置換は非RT側で行い、既存mmap読者は旧inodeを保持する。rate変更は既存のUndo reset境界を維持する。複数proxy公開の途中でI/Oが失敗した場合、live projectと保存済み参照は変わらないが、未参照の新cacheが残る場合がある。既存ファイルをin-place修復する案はmmap安全性のため採用しない。

検証条件・再現と実行結果は[開発レポート](../reports/2026-10-04-demo-rate-proxy-startup.md)に記録する。
