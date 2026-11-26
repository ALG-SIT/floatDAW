import { useLayoutEffect, type RefObject } from "react";

/**
 * Device displays stretch their fixed viewBox to fill the stage (`preserveAspectRatio="none"`),
 * which keeps the plotted curves aligned with pointer input. Text and round handles must not
 * stretch with it, so each of them is counter-scaled by the ratio between the horizontal and
 * vertical viewBox scales (see `device-frame.css`).
 */
export function undistortScaleY(viewBox: { width: number; height: number }, box: { width: number; height: number }): number {
  if (!(viewBox.width > 0 && viewBox.height > 0 && box.width > 0 && box.height > 0)) return 1;
  const sx = box.width / viewBox.width;
  const sy = box.height / viewBox.height;
  const ratio = sx / sy;
  return Number.isFinite(ratio) && ratio > 0 ? ratio : 1;
}

const STRETCHED = 'svg[preserveAspectRatio="none"]';

function update(svg: SVGSVGElement) {
  const vb = svg.viewBox.baseVal;
  const rect = svg.getBoundingClientRect();
  const ratio = vb ? undistortScaleY(vb, rect) : 1;
  svg.style.setProperty("--svg-undistort-y", ratio.toFixed(4));
}

/** Keeps `--svg-undistort-y` current on every stretched display inside `root`. */
export function useUndistortedSvgs(root: RefObject<HTMLElement | null>) {
  useLayoutEffect(() => {
    const element = root.current;
    if (!element || typeof ResizeObserver === "undefined") return;
    const resize = new ResizeObserver(entries => {
      for (const entry of entries) update(entry.target as SVGSVGElement);
    });
    const observed = new Set<SVGSVGElement>();
    const scan = () => {
      for (const svg of element.querySelectorAll<SVGSVGElement>(STRETCHED)) {
        if (observed.has(svg)) continue;
        observed.add(svg);
        update(svg);
        resize.observe(svg);
      }
    };
    scan();
    const mutations = new MutationObserver(scan);
    mutations.observe(element, { childList: true, subtree: true });
    return () => { mutations.disconnect(); resize.disconnect(); };
  }, [root]);
}
