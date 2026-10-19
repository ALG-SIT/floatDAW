# LAME 3.100

`lame-3.100/`は、LAMEの公式配布`lame-3.100.tar.gz`（SHA-256 `ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e`、<https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz>）からエンコーダーのライブラリ部分だけを取り出したものである。ファイルの内容は変更していない。

取り出したのは`COPYING`、`LICENSE`、`README`、`include/lame.h`、`libmp3lame/`直下のCソースとヘッダー、`libmp3lame/vector/`である。デコーダー（`mpglib`と`libmp3lame/mpglib_interface.c`）、NASM用のアセンブラ（`libmp3lame/i386`）、フロントエンド、autotoolsの設定は含めない。`config.h`の代わりに`../csrc/config.h`を使う。
