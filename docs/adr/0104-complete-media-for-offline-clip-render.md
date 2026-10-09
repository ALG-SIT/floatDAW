# ADR-0104: オフラインクリップ描画でmedia全体を読む

- Status: Accepted
- Date: 2026-10-04

## 背景

内蔵機能だけのデモを再度開くと、メディアハッシュとマスター全体のPCMが一致していても、一部の音源ステムは書き出し冒頭10秒に差が出た。音高を変えないオフラインクリップは`MediaBuffer::sample_at`を使っていた。このRT用アクセサーは有限の先読みリングに未キャッシュのフレームがない場合、無音を返す。そのため、高速なオフラインレンダリングや音源ステムの巻き戻しがリングを追い越す。ADR-0101では音高変更と伸縮の事前計算にある同じ問題を修正したが、通常のオフラインクリップのレンダリングは対象外だった。

## 決定

既存offline レンダリング modeをクリップ サンプル accessへ渡す。offlineのpitchなしaudioはmapped proxyを含め`MediaBuffer::samples()`から読み、frame/channel indexと範囲外paddingは従来どおりにする。live audioは`sample_at`と有限streaming ringを維持する。mapped page faultを伴う全体参照はRT コールバック外で実行する。

## 影響

スキーマ、Command、media-cache 方針、dependency、unsafe codeは変更しない。offline経路だけがcache ringによる一時的無音を避ける。

## 検証

resident/streaming回帰では要求クリップから離れた位置で256-frame ringをprimeする。修正前は要求した128-frame offline block全体が無音となり、128 missが発生した一方、resident referenceは非無音だった。修正後はmiss差分0でPCMが完全一致する。実際のsource-STEM反復exportはdemo verification レポートで独立確認する。
