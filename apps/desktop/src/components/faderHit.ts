/** フェーダーの操作領域: 目盛りの文字の上では反応させず、レールとつまみの横幅だけを当たりとする。 */
const HIT_SLOP_PX = 2;

/**
 * `clientX` がレール（`travel` が細いときはその全幅）またはつまみの横幅に入っているか。
 * 目盛りと操作領域が同じ矩形に重なるミキサーのストリップでは、つまみの幅がそのままレール幅を含む。
 * レイアウトが未確定（つまみの幅が0）や座標が無いときは、従来どおり当たりとして扱う。
 */
export function isFaderHitX(travel: HTMLElement, clientX: number | undefined): boolean {
  if (typeof clientX !== "number" || !Number.isFinite(clientX)) return true;
  const thumb = travel.querySelector("span")?.getBoundingClientRect();
  if (!thumb || thumb.width <= 0) return true;
  let left = thumb.left;
  let right = thumb.right;
  const rail = travel.getBoundingClientRect();
  if (rail.width > 0 && rail.width <= thumb.width) {
    left = Math.min(left, rail.left);
    right = Math.max(right, rail.right);
  }
  return clientX >= left - HIT_SLOP_PX && clientX <= right + HIT_SLOP_PX;
}
