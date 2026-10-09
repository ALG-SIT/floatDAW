# Floating Tracksのアイコン素材

1024 × 1024のSVGをIcon Composerへ読み込み、Float DAWのアプリアイコンを作る。各レイヤーはマスクを付けない正方形で、ぼかし、影、グラデーション、透明度、ハイライトはIcon Composerで設定する。

完成した見た目は`FloatDAW-Floating-Tracks.icon`で管理する。`icon-source.png`はDefault表示を1024 × 1024で出力した画像で、同梱アイコンの生成元にする。

## レイヤーの順序

番号付きSVGを読み込み、背面から前面へ次の4グループを並べる。

1. Background: Icon Composerの背景を`#FBFAF8`にする。画像の背景を使う場合は`00-background-optional.svg`を使う。
2. Lower tracks: `10-lilac-track.svg`、`20-blue-track.svg`。
3. Middle tracks: `30-sand-track.svg`、`40-sage-track.svg`。
4. Lead track: `50-terracotta-track.svg`。

`preview.svg`は全レイヤーをまとめた比較画像である。追加レイヤーとして読み込まない。

## 配色と表示

| 対象 | 色 |
| --- | --- |
| 背景 | `#FBFAF8` |
| Lead | `#B86F58` |
| Sage | `#829C88` |
| Sand | `#C8A866` |
| Blue | `#8DA3BF` |
| Lilac | `#A79ABA` |

macOS、1024 × 1024のキャンバスを使い、各レイヤーはx/y 0、scale 100%から調整する。下段と中段の透過と屈折を抑え、Leadの縁を最も明瞭にする。丸いマスク、影、反射はシステムに任せる。Default、Dark、Clear、Tintedと小さい表示サイズを確認する。

## アプリへの反映

1. Default表示を1024 pt、1×で`icon-source.png`へ出力する。
2. `apps/desktop`で`npm run tauri -- icon src-tauri/icons/icon-composer/floating-tracks/icon-source.png --output <temporary-directory>`を実行する。
3. `32x32.png`、`64x64.png`、`128x128.png`、`128x128@2x.png`、`icon.png`、`icon.icns`、`icon.ico`を`src-tauri/icons/`へコピーする。
4. macOSのアプリをビルドし、`Contents/Resources/icon.icns`と`src-tauri/icons/icon.icns`の一致を確認する。
