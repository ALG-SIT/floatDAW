# ADR-0025: Sandbox トランスポート マッピングをメモリ ロックする

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

ADR-0020ではsandbox audio ringにfile-backed `memmap2` マッピングを使った。マッピング作成はRT外だが、メモリ pressure下ではfile-backed マッピングにmajor page faultやdirty-page writebackが起きる可能性がある。

## 決定

この段階ではパスを使うマッピングプロトコルを維持し、作成またはオープン直後にマッピング全体へ`mlock`をかける。マッピングとメモリロックはオーディオコールバック外で行う。RTアクセスはアトミックな読み書きに限る。

最終的な移植可能方式にはnamed shared メモリを推奨する。macOS/Linuxでは`shm_open`、Windowsでは`CreateFileMapping`を使う。childへの引き渡しに既存パスが使え、検証したmacOS経路でpage fault/writebackの懸念を抑えられるため、当面はpath-backed マッピングを維持する。

## 理由

マッピングしたpageをメモリに固定すれば、OSがトランスポート メモリをpage outすることによるRT処理中の遅延を抑えられる。

## 影響

- RT コールバックはpageableなトランスポート メモリに意図せず触れない。
- OSがメモリ ロックを拒否した場合は、RT外のinstantiate失敗として扱い、実プラグインをunavailable/degradedにする。
- Windowsのplatform sign-offには`VirtualLock`またはnamed handleの実装が必要である。
