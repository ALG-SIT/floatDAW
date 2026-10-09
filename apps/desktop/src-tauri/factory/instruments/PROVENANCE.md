# Float Startersの同梱サンプラー音源

Float DAWに8つの音源を同梱し、サンプラーデバイスの「Starter instruments」から`float.sampler`へロードする。7音源は低・中・高の3音を使い、近い基準音から再生する。

## ライセンスと出典

同梱ファイルは[CC0 1.0（public domain dedication）](https://creativecommons.org/publicdomain/zero/1.0/)で公開され、帰属表示を要求しない。

[FreePats](https://freepats.zenvoid.org/)の7音源は、音源ごとにCC0の宣言を確認したものを使う。FreePats全体をCC0として扱わず、GPLやCC-BYの音源セットと区別する。steel-string guitarはGPLのため使わない。Droneは[Sonic Pi](https://github.com/sonic-pi-net/sonic-pi)の`etc/samples`を使い、同ディレクトリの`README.md`にCC0の宣言がある。

| Instrument | Zones | Bank | Bank licence |
| --- | --- | --- | --- |
| Piano | 3 | Upright Piano KW (small), FreePats | CC0 (`cc0.txt` in the 音源セット) |
| Nylon Guitar | 3 | Spanish Classical Guitar, FreePats | CC0 (`cc0.txt` in the 音源セット) |
| Electric Guitar | 3 | EGuitar FSBS Clean, bridge (small), FreePats | CC0 (`LICENSE.txt` in the 音源セット) |
| Electric Bass | 3 | Finger Bass YR, FreePats | CC0 (`LICENSE.txt` in the 音源セット) |
| Harp | 3 | Concert Harp (small), FreePats | CC0 (stated on its page) |
| Clarinet | 3 | Clarinet 1, FreePats | CC0 (stated on its page) |
| Xylophone | 3 | Xylophone, medium mallets, FreePats | CC0 (stated on its page) |
| Drone | 1 | `ambi_drone`, Sonic Pi | CC0 |

## ファイルの処理

Piano、両Guitar、Bass、Droneは元ファイルをそのまま使う。Harp、Clarinet、XylophoneはWAVを`afconvert -f flac -d flac`でFLACへ可逆変換した。サンプル値を変えず、切り取り、正規化、音高変更、フィルター処理を行っていない。

## 単音の選別

鍵盤の素材には一つの音を使う。フレーズと和音は、鍵盤を押すと全体が移調されるため除く。以前の`guit_harmonics`はE3→E4→B4→E5→B5の5つのアタック、`ambi_piano`は基本音F1を含んでいた。

- 30 msのRMS エンベロープのpeakからアタック数を求め、複数のアタックを持つ素材を除く。
- ファイル全体の音高を追跡し、一つの音を保持する素材を選ぶ。A3→G#3→A2→G#2→F#2と変化する和音の`ambi_choir`は除いた。
- 3つのゾーンの音域を分け、鍵盤の複数オクターブを扱う。

## 基準音とチューニング

ファイル名の音高と実際の音を照合する。指定音と上下オクターブの倍音列にスペクトルを対応づけ、最も一致するオクターブを基準音にする。強い倍音のpeakから残るずれを求め、素材を加工せずゾーンの`tune`で補正する。

Xylophoneのファイル名は記譜音で、`C4_ff`は実音C5である。Pianoの低音は15 cents低く、Clarinetの中音は19 cents高い。表に各ゾーンの実音と補正値を示す。

| Instrument | File | Named | Sounding root | Offset | `tune` |
| --- | --- | --- | --- | --- | --- |
| Piano | `piano_low` | F#2 | F#2 (42) | −15 cents | +0.15 |
| Piano | `piano_mid` | F#4 | F#4 (66) | −0.5 cents | +0.01 |
| Piano | `piano_high` | F#6 | F#6 (90) | −7 cents | +0.07 |
| Nylon Guitar | `nylon_low` | E2 | E2 (40) | −1 cent | +0.01 |
| Nylon Guitar | `nylon_mid` | E3 | E3 (52) | +4 cents | −0.04 |
| Nylon Guitar | `nylon_high` | E4 | E4 (64) | 0 cents | 0.00 |
| Electric Guitar | `eguitar_low` | A2 | A2 (45) | +2 cents | −0.02 |
| Electric Guitar | `eguitar_mid` | E3 | E3 (52) | +1 cent | −0.01 |
| Electric Guitar | `eguitar_high` | G4 | G4 (67) | −2 cents | +0.02 |
| Electric Bass | `bass_low` | E1 | E1 (28) | +2 cents | −0.02 |
| Electric Bass | `bass_mid` | A1 | A1 (33) | +3 cents | −0.03 |
| Electric Bass | `bass_high` | D2 | D2 (38) | −4 cents | +0.04 |
| Harp | `harp_low` | D2 | D2 (38) | −2 cents | +0.02 |
| Harp | `harp_mid` | D4 | D4 (62) | −13 cents | +0.13 |
| Harp | `harp_high` | D6 | D6 (86) | −7 cents | +0.08 |
| Clarinet | `clarinet_low` | D3 | D3 (50) | +6 cents | −0.06 |
| Clarinet | `clarinet_mid` | D4 | D4 (62) | +19 cents | −0.19 |
| Clarinet | `clarinet_high` | D5 | D5 (74) | +10 cents | −0.10 |
| Xylophone | `xylophone_low` | C4 | **C5 (72)** | +14 cents | −0.14 |
| Xylophone | `xylophone_mid` | C5 | **C6 (84)** | +14 cents | −0.14 |
| Xylophone | `xylophone_high` | C6 | **C7 (96)** | +16 cents | −0.16 |
| Drone | `drone` | — | C3 (48) | +16 cents | −0.16 |

## 音量の補正

各音源を中音ゾーンの基準音で演奏し、ヘッドレスエンジンのマスターを`floatctl … capture`で取得して`float-audio-lab analyze`でpeakを測定した。ゾーンの`gain_db`を調整し、peakを−10.5 dBFSへそろえる。補正は利用者が変えられる設定値とし、素材ファイルを加工しない。

| Instrument | Peak before | `gain_db` | Peak after |
| --- | --- | --- | --- |
| Piano | 0.314 | −0.4 | 0.300 |
| Nylon Guitar | 0.310 | −0.3 | 0.300 |
| Electric Guitar | 0.314 | −0.4 | 0.299 |
| Electric Bass | 0.310 | −0.3 | 0.300 |
| Harp | 0.314 | −0.4 | 0.300 |
| Clarinet | 0.325 | −0.7 | 0.300 |
| Xylophone | 0.308 | −0.2 | 0.301 |
| Drone | 0.153 | +5.8 | 0.299 |
