import { describe, expect, it } from "vitest";
import { packQuadVertices } from "./WebGL2Renderer";

const FLOATS_PER_VERTEX = 6;
const VERTS_PER_QUAD = 6;
const FLOATS_PER_QUAD = FLOATS_PER_VERTEX * VERTS_PER_QUAD; // 36

describe("packQuadVertices", () => {
  it("packs quad N exactly at float indices [N*36, (N+1)*36)", () => {
    const verts = new Float32Array(4 * FLOATS_PER_QUAD).fill(Number.NaN);
    packQuadVertices(verts, 0, -1, 1, -0.5, 0.5, [0.1, 0.2, 0.3, 0.4]);
    packQuadVertices(verts, 1, 0, 0, 0.25, -0.25, [0.5, 0.6, 0.7, 0.8]);
    packQuadVertices(verts, 3, 0.9, 0.9, 1, 1, [1, 1, 1, 1]);

    // quad 0: fully written, first vertex = (x0, y0, color)
    expect(Array.from(verts.slice(0, FLOATS_PER_VERTEX))).toEqual([-1, 1, 0.1, 0.2, 0.3, 0.4].map((n) => Math.fround(n)));
    for (let i = 0; i < FLOATS_PER_QUAD; i++) expect(verts[i]).not.toBeNaN();

    // quad 1 starts exactly at float 36 (the 0046 stride bug wrote it at 216)
    const q1 = FLOATS_PER_QUAD;
    expect(Array.from(verts.slice(q1, q1 + FLOATS_PER_VERTEX))).toEqual([0, 0, 0.5, 0.6, 0.7, 0.8].map((n) => Math.fround(n)));
    for (let i = q1; i < q1 + FLOATS_PER_QUAD; i++) expect(verts[i]).not.toBeNaN();

    // quad 2 slot untouched
    for (let i = 2 * FLOATS_PER_QUAD; i < 3 * FLOATS_PER_QUAD; i++) expect(verts[i]).toBeNaN();

    // quad 3 written in place, last float of its slot is alpha of last vertex
    expect(verts[4 * FLOATS_PER_QUAD - 1]).toBe(1);
  });

  it("covers all six vertices with the two-triangle winding", () => {
    const verts = new Float32Array(FLOATS_PER_QUAD);
    packQuadVertices(verts, 0, -1, -1, 1, 1, [0, 0, 0, 1]);
    const xy = Array.from({ length: VERTS_PER_QUAD }, (_, i) => [verts[i * 6], verts[i * 6 + 1]]);
    expect(xy).toEqual([[-1, -1], [1, -1], [-1, 1], [1, -1], [1, 1], [-1, 1]]);
  });
});
