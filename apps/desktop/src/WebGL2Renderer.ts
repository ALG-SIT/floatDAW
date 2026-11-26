import { resolveClipColor, type TrackColors } from "./components/trackColors";
import type { TrackDetail } from "./types";
import {
  type PeakData,
  type TimelineRenderer,
  type Viewport,
  clipEndTick,
  clipEndSample,
  clipLengthSamples,
  clipStartSample,
  clipStartTick,
  clipToPixels,
  beatTickToSample,
  midiNotePixelRange,
  meterPosition,
  sampleToBeatTick,
  TICKS_PER_QUARTER,
  sampleToX,
} from "./renderer";
import { visibleWaveformColumns } from "./waveform";
import { currentResolvedTheme } from "./theme";
import type { ResolvedTheme } from "./theme";

// Each vertex: x, y (NDC), r, g, b, a
const FLOATS_PER_VERTEX = 6;
const VERTS_PER_QUAD = 6;
const MAX_QUADS = 16_384;

/** Clip body inset and corner radius in CSS px; must match `.timeline-region` (top +5, height lane-10, `--radius-sm`). */
export const CLIP_BODY_INSET_PX = 5;
export const CLIP_CORNER_RADIUS_PX = 6;

export interface PixelRect { x: number; y: number; w: number; h: number }

/**
 * Splits a rounded rectangle into axis-aligned strips: one strip per pixel row inside the
 * top and bottom corner bands, plus the straight middle. Drawing these with the existing
 * flat-colour quads keeps the clip fill inside the rounded DOM border.
 */
export function roundedRectStrips(x: number, y: number, w: number, h: number, radius: number): PixelRect[] {
  if (w <= 0 || h <= 0) return [];
  const r = Math.max(0, Math.min(radius, w / 2, h / 2));
  const rows = Math.floor(r);
  if (rows === 0) return [{ x, y, w, h }];
  const strips: PixelRect[] = [];
  for (let i = 0; i < rows; i++) {
    const dy = r - (i + 0.5);
    const inset = r - Math.sqrt(Math.max(0, r * r - dy * dy));
    const sw = w - 2 * inset;
    if (sw <= 0) continue;
    strips.push({ x: x + inset, y: y + i, w: sw, h: 1 });
    strips.push({ x: x + inset, y: y + h - i - 1, w: sw, h: 1 });
  }
  const middle = h - 2 * rows;
  if (middle > 0) strips.push({ x, y: y + rows, w, h: middle });
  return strips;
}

const VERT_SRC = `#version 300 es
precision highp float;
in vec2 a_pos;
in vec4 a_color;
out vec4 v_color;
void main() {
  gl_Position = vec4(a_pos, 0.0, 1.0);
  v_color = a_color;
}`;

const FRAG_SRC = `#version 300 es
precision mediump float;
in vec4 v_color;
out vec4 out_color;
void main() {
  out_color = v_color;
}`;

/** Theme-dependent timeline colors; WebGL quads take [r, g, b, a], the 2D overlay CSS strings. */
export interface TimelinePalette {
  laneBg: RGBA;
  laneSep: RGBA;
  clipMuted: RGBA;
  waveform: RGBA;
  loopBoundary: RGBA;
  rulerBg: RGBA;
  midiNote: RGBA;
  /** Unselected clip body = track color * clipTint[0] + clipTint[1]. */
  clipTint: [number, number];
  /** Selected clip body = track color * selectedTint. */
  selectedTint: number;
  rulerFill: string;
  rulerText: string;
  tempoMarker: string;
}

const LIGHT_PALETTE: TimelinePalette = {
  laneBg: [0.977, 0.97, 0.955, 1],
  laneSep: [0.95, 0.94, 0.92, 1],
  clipMuted: [0.78, 0.77, 0.74, 1],
  waveform: [0.32, 0.27, 0.24, 0.7],
  loopBoundary: [0.3, 0.27, 0.24, 0.28],
  rulerBg: [0.977, 0.97, 0.955, 1],
  midiNote: [0.26, 0.29, 0.25, 0.8],
  clipTint: [0.65, 0.35],
  selectedTint: 1,
  rulerFill: "#f9f7f4",
  rulerText: "#66625c",
  tempoMarker: "#86513b",
};

const DARK_PALETTE: TimelinePalette = {
  laneBg: [0.086, 0.086, 0.094, 1],
  laneSep: [0.133, 0.133, 0.149, 1],
  clipMuted: [0.29, 0.28, 0.26, 1],
  waveform: [0.95, 0.93, 0.9, 0.7],
  loopBoundary: [0.92, 0.89, 0.84, 0.22],
  rulerBg: [0.086, 0.086, 0.094, 1],
  midiNote: [0.95, 0.96, 0.93, 0.82],
  clipTint: [0.5, 0.06],
  selectedTint: 0.78,
  rulerFill: "#161618",
  rulerText: "#9c9ca4",
  tempoMarker: "#d4906f",
};

/** Palette for the theme currently painted on the document. */
export function timelinePalette(theme: ResolvedTheme = currentResolvedTheme()): TimelinePalette {
  return theme === "dark" ? DARK_PALETTE : LIGHT_PALETTE;
}

const RULER_HEIGHT_PX = 48;
const TIME_SCALE_HEIGHT_PX = 24;

export type RGBA = [number, number, number, number];

/** Draws the ruler ticks and labels used by both the scrolling canvas and its pinned header. */
export function drawTimelineRuler(ctx: CanvasRenderingContext2D, vp: Viewport, clear = false): void {
  const rulerHeight = RULER_HEIGHT_PX * vp.dpr;
  const timeScaleHeight = TIME_SCALE_HEIGHT_PX * vp.dpr;
  const palette = timelinePalette();
  if (clear) {
    ctx.clearRect(0, 0, vp.widthPx, rulerHeight);
    ctx.fillStyle = palette.rulerFill;
    ctx.fillRect(0, 0, vp.widthPx, rulerHeight);
  }

  ctx.fillStyle = palette.rulerText;
  ctx.font = `${10 * vp.dpr}px monospace`;
  ctx.textBaseline = "top";
  const visibleStartBeat = sampleToBeatTick(vp.startSample, vp) / TICKS_PER_QUARTER;
  const visibleEndBeat = sampleToBeatTick(vp.endSample, vp) / TICKS_PER_QUARTER;
  const representativeBeat = Math.floor(visibleStartBeat);
  const beatSamples = Math.max(1,
    beatTickToSample((representativeBeat + 1) * TICKS_PER_QUARTER, vp)
      - beatTickToSample(representativeBeat * TICKS_PER_QUARTER, vp));
  const beatWidth = (beatSamples / (vp.endSample - vp.startSample)) * vp.widthPx;
  const beatStride = beatWidth >= 36 * vp.dpr ? 1 : Math.max(4, Math.ceil((60 * vp.dpr) / beatWidth / 4) * 4);
  const firstBeat = Math.ceil(visibleStartBeat / beatStride) * beatStride;
  for (let beatIndex = firstBeat; beatIndex <= visibleEndBeat; beatIndex += beatStride) {
    const s = beatTickToSample(beatIndex * TICKS_PER_QUARTER, vp);
    const x = sampleToX(s, vp);
    ctx.fillRect(x, timeScaleHeight - 4 * vp.dpr, vp.dpr, 3 * vp.dpr);
    const position = meterPosition(beatIndex * TICKS_PER_QUARTER, vp.meterSegments);
    const label = beatStride === 1 && !position.isBar
      ? `${position.bar}.${position.beat}`
      : `${position.bar}`;
    ctx.fillText(label, x + 2 * vp.dpr, 2 * vp.dpr);
  }

  let lastTempoLabelEnd = -Infinity;
  for (const change of vp.tempoChanges ?? []) {
    if (change.start_sample < vp.startSample || change.start_sample >= vp.endSample) continue;
    const x = sampleToX(change.start_sample, vp);
    ctx.fillStyle = palette.tempoMarker;
    ctx.fillRect(x - vp.dpr, 0, Math.max(2, 2 * vp.dpr), timeScaleHeight);
    ctx.font = `${10 * vp.dpr}px monospace`;
    // Tempo labels sit on their own line below the bar numbers so they never collide.
    // Skip a label that would be drawn on top of the previous one (changes packed closer than the text is wide).
    const tempoLabel = `${change.bpm.toFixed(1)} BPM`;
    const labelLeft = x + 4 * vp.dpr;
    const labelRight = labelLeft + ctx.measureText(tempoLabel).width;
    if (labelLeft >= lastTempoLabelEnd && labelRight <= vp.widthPx) {
      ctx.fillText(tempoLabel, labelLeft, 13 * vp.dpr);
      lastTempoLabelEnd = labelRight + 4 * vp.dpr;
    }
    ctx.font = `${10 * vp.dpr}px monospace`;
    ctx.fillStyle = palette.rulerText;
  }
}

export class WebGL2Renderer implements TimelineRenderer {
  private gl: WebGL2RenderingContext;
  private program: WebGLProgram;
  private vao: WebGLVertexArrayObject;
  private vbo: WebGLBuffer;
  private verts: Float32Array;
  private quadCount = 0;
  private peaks = new Map<string, PeakData>();
  private overlayCtx: CanvasRenderingContext2D;

  constructor(
    private canvas: HTMLCanvasElement,
    private overlay: HTMLCanvasElement,
  ) {
    const gl = canvas.getContext("webgl2");
    if (!gl) throw new Error("WebGL2 not available");
    this.gl = gl;
    this.program = createProgram(gl, VERT_SRC, FRAG_SRC);
    this.vao = gl.createVertexArray()!;
    this.vbo = gl.createBuffer()!;
    this.verts = new Float32Array(MAX_QUADS * VERTS_PER_QUAD * FLOATS_PER_VERTEX);
    const ctx = overlay.getContext("2d");
    if (!ctx) throw new Error("2D overlay unavailable");
    this.overlayCtx = ctx;
    this.setupVao();
  }

  private setupVao(): void {
    const { gl, program, vao, vbo } = this;
    const stride = FLOATS_PER_VERTEX * 4;
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
    gl.bufferData(gl.ARRAY_BUFFER, this.verts.byteLength, gl.DYNAMIC_DRAW);
    const posLoc = gl.getAttribLocation(program, "a_pos");
    const colLoc = gl.getAttribLocation(program, "a_color");
    gl.enableVertexAttribArray(posLoc);
    gl.vertexAttribPointer(posLoc, 2, gl.FLOAT, false, stride, 0);
    gl.enableVertexAttribArray(colLoc);
    gl.vertexAttribPointer(colLoc, 4, gl.FLOAT, false, stride, 8);
    gl.bindVertexArray(null);
  }

  resize(widthPx: number, heightPx: number): void {
    this.canvas.width = widthPx;
    this.canvas.height = heightPx;
    this.overlay.width = widthPx;
    this.overlay.height = heightPx;
    this.gl.viewport(0, 0, widthPx, heightPx);
  }

  updatePeaks(mediaId: string, peaks: PeakData): void {
    this.peaks.set(mediaId, peaks);
  }

  clearPeaks(): void {
    this.peaks.clear();
  }

  deletePeaks(clipId: string): void {
    this.peaks.delete(clipId);
  }

  draw(
    vp: Viewport,
    tracks: TrackDetail[],
    selectedClipIds: ReadonlySet<string>,
    _peaksMap: Map<string, PeakData>,
    loopEnabled: boolean,
    loopStart: number,
    loopEnd: number,
    trackLayouts?: { top: number; height: number; lanes: { top: number; height: number }[] }[],
    trackColors?: TrackColors,
  ): void {
    const { gl } = this;
    this.quadCount = 0;
    const palette = timelinePalette();

    // Ruler background
    const rulerHeight = RULER_HEIGHT_PX * vp.dpr;
    this.pushQuad(0, 0, vp.widthPx, rulerHeight, palette.rulerBg, vp);

    const contentY = rulerHeight;
    // Give unused space below the last lane the same alternating background
    // used by the timeline lanes instead of leaving a flat WebGL clear region.
    this.pushQuad(0, contentY, vp.widthPx, Math.max(0, vp.heightPx - contentY), palette.laneSep, vp);
    let visibleClips = 0;
    let visibleAudioClips = 0;
    for (let ti = 0; ti < tracks.length; ti++) {
      for (const clip of tracks[ti].clips) {
        if (clipToPixels(clip, ti, { ...vp, heightPx: vp.heightPx - contentY })) {
          visibleClips++;
          if (clip.content.type === "audio") visibleAudioClips++;
        }
      }
    }
    const bodyQuads = 2 * Math.floor(CLIP_CORNER_RADIUS_PX * vp.dpr) + 1;
    const waveformColumnLimit = visibleAudioClips === 0 ? 0 : Math.max(1,
      Math.floor((MAX_QUADS - 1 - tracks.length - visibleClips * bodyQuads) / visibleAudioClips));

    // Track lane backgrounds
    if (trackLayouts) {
      for (let i = 0; i < trackLayouts.length; i++) {
        const layout = trackLayouts[i];
        const col: RGBA = i % 2 === 0 ? palette.laneBg : palette.laneSep;
        // Track body background
        this.pushQuad(0, layout.top * vp.dpr, vp.widthPx, vp.laneHeightPx, col, vp);
        // Automation lanes background
        for (const lane of layout.lanes) {
          this.pushQuad(0, lane.top * vp.dpr, vp.widthPx, lane.height * vp.dpr, palette.laneSep, vp);
          // Separator line
          this.pushQuad(0, (lane.top + lane.height - 1) * vp.dpr, vp.widthPx, 1 * vp.dpr, palette.loopBoundary, vp);
        }
      }
    } else {
      for (let i = 0; i < tracks.length; i++) {
        const y = contentY + i * vp.laneHeightPx;
        const col: RGBA = i % 2 === 0 ? palette.laneBg : palette.laneSep;
        this.pushQuad(0, y, vp.widthPx, vp.laneHeightPx, col, vp);
      }
    }

    // Clips
    for (let ti = 0; ti < tracks.length; ti++) {
      const track = tracks[ti];
      for (const clip of track.clips) {
        const px = clipToPixels(clip, ti, { ...vp, heightPx: vp.heightPx - contentY });
        if (!px) continue;
        if (trackLayouts) {
          px.y = (trackLayouts[ti].top - RULER_HEIGHT_PX) * vp.dpr;
          px.h = vp.laneHeightPx; // clip height is fixed
        }
        const cy = contentY + px.y;
        // The body matches the rounded DOM region box exactly, so no square corner shows outside its border.
        const bodyY = cy + CLIP_BODY_INSET_PX * vp.dpr;
        const bodyH = Math.max(1, px.h - 2 * CLIP_BODY_INSET_PX * vp.dpr);
        const selected = selectedClipIds.has(clip.clip_id);
        const muted = track.mute;
        const hex = resolveClipColor(clip.color, track.track_id, trackColors);
        const rgb: RGBA = [parseInt(hex.slice(1,3),16)/255, parseInt(hex.slice(3,5),16)/255, parseInt(hex.slice(5,7),16)/255, 1];
        const baseColor = muted
          ? palette.clipMuted
          : selected
            ? [rgb[0] * palette.selectedTint, rgb[1] * palette.selectedTint, rgb[2] * palette.selectedTint, 1] as RGBA
            : [
              rgb[0] * palette.clipTint[0] + palette.clipTint[1],
              rgb[1] * palette.clipTint[0] + palette.clipTint[1],
              rgb[2] * palette.clipTint[0] + palette.clipTint[1],
              1,
            ] as RGBA;
        // Clip body
        for (const strip of roundedRectStrips(px.x, bodyY, px.w, bodyH, CLIP_CORNER_RADIUS_PX * vp.dpr)) {
          this.pushQuad(strip.x, strip.y, strip.w, strip.h, baseColor, vp);
        }

        // Waveform peaks
        if (clip.content.type === "audio") {
          const peak =
            this.peaks.get(clip.clip_id) ?? _peaksMap.get(clip.clip_id);
          if (peak && peak.bins > 0 && px.w > 1) {
            const sourceStart = clip.content.value.source_start;
            const sourceLength = clip.content.value.source_len;
            const stretch = clip.content.value.stretch;
            const sourcePass = stretch.type === "rate" ? sourceLength * stretch.value : sourceLength;
            const looped = clip.content.value.looped === true && sourcePass > 0;
            // The loop period is a fraction of the clip's timeline length, which is
            // ticks for a musical extent; compare like with like in samples.
            const clipSamples = clipLengthSamples(clip, vp);
            const periodW = looped && clipSamples > 0 ? px.fullW * sourcePass / clipSamples : px.fullW;
            const repeats = looped ? Math.max(1, Math.ceil(px.fullW / periodW)) : 1;
            const columnsPerRepeat = Math.max(1, Math.floor(waveformColumnLimit / repeats));
            for (let repeat = 0; repeat < repeats; repeat++) {
              const repeatX = px.fullX + repeat * periodW;
              const repeatW = Math.min(periodW, px.fullX + px.fullW - repeatX);
              if (repeatW <= 0) break;
              this.drawPeaks(peak, sourceStart, sourceLength, repeatX, bodyY, periodW,
                bodyH, px.x, Math.min(px.x + px.w, repeatX + repeatW), columnsPerRepeat, vp,
                palette.waveform);
              if (repeat > 0 && repeatX >= px.x && repeatX <= px.x + px.w) {
                this.pushQuad(repeatX, bodyY, Math.max(1, vp.dpr), bodyH,
                  palette.loopBoundary, vp);
              }
            }
          }
        }

        // MIDI note preview: one quad per note inside the clip body so a MIDI clip is
        // distinguishable from an empty one without opening the piano roll.
        // Note positions are canonical ticks, so a sample-extent MIDI clip needs
        // its length converted rather than skipped (which left it looking empty).
        const midiClipTicks = clip.content.type === "midi"
          ? clipEndTick(clip, vp) - clipStartTick(clip, vp)
          : 0;
        if (clip.content.type === "midi" && midiClipTicks > 0) {
          const notes = clip.content.value.notes;
          if (notes.length > 0 && px.w > 4) {
            let minKey = 127;
            let maxKey = 0;
            for (const note of notes) {
              if (note.key < minKey) minKey = note.key;
              if (note.key > maxKey) maxKey = note.key;
            }
            const span = Math.max(12, maxKey - minKey + 1);
            const lowKey = (minKey + maxKey) / 2 - span / 2;
            // Reserve a title band (the HTML clip label) so notes never draw under the name.
            const innerTop = cy + 24 * vp.dpr;
            const innerH = Math.max(4 * vp.dpr, px.h - 32 * vp.dpr);
            const rowH = innerH / span;
            const clipStartX = sampleToX(clipStartSample(clip, vp), vp);
            const clipEndX = sampleToX(clipEndSample(clip, vp), vp);
            const budget = Math.max(0, MAX_QUADS - this.quadCount - 8);
            const step = Math.max(1, Math.ceil(notes.length / Math.max(1, budget)));
            for (let i = 0; i < notes.length; i += step) {
              const note = notes[i];
              const noteRange = midiNotePixelRange(clip, note, vp);
              const nx = noteRange.start;
              const nxEnd = noteRange.end;
              const x0 = Math.max(px.x, clipStartX, nx);
              const x1 = Math.min(px.x + px.w, clipEndX, nxEnd);
              if (x1 <= x0) continue;
              const ny = innerTop + (lowKey + span - 1 - note.key) * rowH;
              this.pushQuad(x0, ny, x1 - x0, Math.max(vp.dpr, rowH - vp.dpr), palette.midiNote, vp);
            }
          }
        }
      }
    }

    // Upload and draw
    gl.useProgram(this.program);
    gl.bindVertexArray(this.vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.vbo);
    gl.bufferSubData(
      gl.ARRAY_BUFFER,
      0,
      this.verts,
      0,
      this.quadCount * VERTS_PER_QUAD * FLOATS_PER_VERTEX,
    );
    const [clearR, clearG, clearB] = palette.laneBg;
    gl.clearColor(clearR, clearG, clearB, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.drawArrays(gl.TRIANGLES, 0, this.quadCount * VERTS_PER_QUAD);
    gl.bindVertexArray(null);

    // Overlay: ruler text and clip labels (2D canvas)
    this.drawOverlay(vp, tracks, selectedClipIds, contentY, loopEnabled, loopStart, loopEnd, trackLayouts);
  }

  private drawPeaks(
    peak: PeakData,
    sourceStart: number,
    sourceLength: number,
    clipX: number,
    clipY: number,
    clipW: number,
    clipH: number,
    visibleStartX: number,
    visibleEndX: number,
    maxColumns: number,
    vp: Viewport,
    color: RGBA,
  ): void {
    const mid = clipY + clipH / 2;
    const half = clipH / 2;
    const columns = visibleWaveformColumns(peak, sourceStart, sourceLength, clipX, clipW,
      visibleStartX, visibleEndX, maxColumns);
    for (const column of columns) {
      const yTop = mid + column.min * half;
      const yBot = mid + column.max * half;
      const h = Math.max(1, yBot - yTop);
      this.pushQuad(column.x, yTop, column.width, h, color, vp);
    }
  }

  private drawOverlay(
    vp: Viewport,
    tracks: TrackDetail[],
    _selectedClipIds: ReadonlySet<string>,
    contentY: number,
    loopEnabled: boolean,
    loopStart: number,
    loopEnd: number,
    trackLayouts?: { top: number; height: number; lanes: { top: number; height: number }[] }[],
  ): void {
    const ctx = this.overlayCtx;
    ctx.clearRect(0, 0, vp.widthPx, vp.heightPx);

    // Loop region highlight
    if (loopEnabled && loopStart < loopEnd) {
      const startX = sampleToX(loopStart, vp);
      const endX = sampleToX(loopEnd, vp);
      const w = endX - startX;
      if (w > 0 && startX < vp.widthPx && endX > 0) {
        ctx.fillStyle = "rgba(255, 165, 0, 0.12)";
        ctx.fillRect(startX, 0, w, vp.heightPx);
        ctx.fillStyle = "rgba(255, 165, 0, 0.25)";
        ctx.fillRect(startX, 0, w, contentY);
        ctx.strokeStyle = "rgba(255, 165, 0, 0.8)";
        ctx.lineWidth = vp.dpr;
        ctx.beginPath();
        ctx.moveTo(startX, 0);
        ctx.lineTo(startX, vp.heightPx);
        ctx.moveTo(endX, 0);
        ctx.lineTo(endX, vp.heightPx);
        ctx.stroke();
      }
    }

    // Ruler tick marks and labels; also reused by the pinned ruler canvas.
    drawTimelineRuler(ctx, vp);

  }

  // pushQuad adds 6 vertices (2 triangles) for a pixel-space rect into this.verts.
  private pushQuad(
    xPx: number,
    yPx: number,
    wPx: number,
    hPx: number,
    color: RGBA,
    vp: Viewport,
  ): void {
    if (this.quadCount >= MAX_QUADS) return;
    const x0 = (xPx / vp.widthPx) * 2 - 1;
    const y0 = 1 - (yPx / vp.heightPx) * 2;
    const x1 = ((xPx + wPx) / vp.widthPx) * 2 - 1;
    const y1 = 1 - ((yPx + hPx) / vp.heightPx) * 2;
    packQuadVertices(this.verts, this.quadCount, x0, y0, x1, y1, color);
    this.quadCount++;
  }

  destroy(): void {
    const { gl } = this;
    gl.deleteBuffer(this.vbo);
    gl.deleteVertexArray(this.vao);
    gl.deleteProgram(this.program);
  }
}

function setVert(
  v: Float32Array,
  idx: number,
  x: number,
  y: number,
  r: number,
  g: number,
  b: number,
  a: number,
): void {
  const o = idx * FLOATS_PER_VERTEX;
  v[o] = x;
  v[o + 1] = y;
  v[o + 2] = r;
  v[o + 3] = g;
  v[o + 4] = b;
  v[o + 5] = a;
}

/// Writes one quad (2 triangles, 6 vertices) at the vertex-buffer slot for
/// `quadIndex`. Quad N occupies float indices [N*36, (N+1)*36) — regression
/// guard for the 0046 stride bug where the base was pre-multiplied by
/// FLOATS_PER_VERTEX and only the first ~1/6 of quads reached the GPU upload.
export function packQuadVertices(
  v: Float32Array,
  quadIndex: number,
  x0: number,
  y0: number,
  x1: number,
  y1: number,
  color: RGBA,
): void {
  const [r, g, b, a] = color;
  const base = quadIndex * VERTS_PER_QUAD;
  // tri 1
  setVert(v, base + 0, x0, y0, r, g, b, a);
  setVert(v, base + 1, x1, y0, r, g, b, a);
  setVert(v, base + 2, x0, y1, r, g, b, a);
  // tri 2
  setVert(v, base + 3, x1, y0, r, g, b, a);
  setVert(v, base + 4, x1, y1, r, g, b, a);
  setVert(v, base + 5, x0, y1, r, g, b, a);
}

function createProgram(
  gl: WebGL2RenderingContext,
  vertSrc: string,
  fragSrc: string,
): WebGLProgram {
  const vert = compileShader(gl, gl.VERTEX_SHADER, vertSrc);
  const frag = compileShader(gl, gl.FRAGMENT_SHADER, fragSrc);
  const prog = gl.createProgram()!;
  gl.attachShader(prog, vert);
  gl.attachShader(prog, frag);
  gl.linkProgram(prog);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
    throw new Error("Shader link failed: " + gl.getProgramInfoLog(prog));
  }
  gl.deleteShader(vert);
  gl.deleteShader(frag);
  return prog;
}

function compileShader(
  gl: WebGL2RenderingContext,
  type: number,
  src: string,
): WebGLShader {
  const shader = gl.createShader(type)!;
  gl.shaderSource(shader, src);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    throw new Error("Shader compile failed: " + gl.getShaderInfoLog(shader));
  }
  return shader;
}
