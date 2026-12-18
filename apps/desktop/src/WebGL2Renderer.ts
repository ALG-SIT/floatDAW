import type { GroupPreviewRegion } from "./groupPreview";
import { resolveTrackColor, resolveClipColor, type TrackColors } from "./components/trackColors";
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
  CLIP_BODY_INSET_PX,
  CLIP_TITLE_HEIGHT_PX,
  beatTickToSample,
  midiNotePixelRange,
  meterBeatTicksAt,
  meterGroupStartsAt,
  barPositionToTick,
  tickToBarPosition,
  sampleToBeatTick,
  sampleToX,
  xToSample,
} from "./renderer";
import { visibleWaveformColumns } from "./waveform";
import { repeatPasses } from "./timelineClipEdge";
import { timelinePalette } from "./timelinePalette";

// Each vertex: x, y (NDC), r, g, b, a
const FLOATS_PER_VERTEX = 6;
const VERTS_PER_QUAD = 6;
const MAX_QUADS = 16_384;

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

export { timelinePalette, type TimelinePalette } from "./timelinePalette";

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
  const marks = timelineGridMarks(vp);
  for (const { x, bar, beat, isBar, isGroup, labelled } of marks) {
    const height = (isBar ? 4 : isGroup ? 3 : 2) * vp.dpr;
    ctx.fillRect(x, timeScaleHeight - height, vp.dpr, height);
    if (labelled) ctx.fillText(isBar ? `${bar}` : `${bar}.${beat}`, x + 2 * vp.dpr, 2 * vp.dpr);
  }
}

/** `labelled`: 番号を出す印。小節番号は曲頭からの絶対位置で間引き、スクロールしても奇偶が入れ替わらない。 */
interface TimelineGridMark { x: number; bar: number; beat: number; isBar: boolean; isGroup?: boolean; labelled: boolean }
const RULER_LABEL_MIN_SPACING_PX = 36;

/** Pixel-aligned musical marks shared by the pinned ruler and the grid. */
export function timelineGridMarks(vp: Viewport): TimelineGridMark[] {
  if (vp.widthPx <= 0 || vp.endSample <= vp.startSample) return [];
  const { meterSegments } = vp;
  const marks: TimelineGridMark[] = [];
  const barAtSample = (sample: number) => tickToBarPosition(sampleToBeatTick(sample, vp), meterSegments);
  const projectX = (tick: number) => sampleToX(beatTickToSample(tick, vp), vp);
  const endBar = Math.floor(barAtSample(vp.endSample));
  for (let bar = Math.floor(barAtSample(vp.startSample)); bar <= endBar;) {
    const start = barPositionToTick(bar, meterSegments);
    const end = barPositionToTick(bar + 1, meterSegments);
    const x = projectX(start);
    const pixel = Math.round(x);
    const barWidth = projectX(end) - x;
    // 画面左端ではなく曲頭の小節1から数える: (小節-1) が間隔で割り切れる小節だけに番号を出す。
    const barStride = Math.max(1, Math.ceil(RULER_LABEL_MIN_SPACING_PX * vp.dpr / Math.max(barWidth, 1e-6)));
    if (x >= 0 && pixel < vp.widthPx && pixel !== marks.at(-1)?.x) marks.push({ x: pixel, bar, beat: 1, isBar: true, labelled: (bar - 1) % barStride === 0 });
    if (barWidth > 48 * vp.dpr) {
      const step = meterBeatTicksAt(start, meterSegments);
      const groups = meterGroupStartsAt(start, meterSegments);
      for (let beat = 2, tick = start + step; tick < end; beat++, tick = start + (beat - 1) * step) {
        const beatX = projectX(tick);
        const beatPx = projectX(Math.min(tick + step, end)) - beatX;
        if (beatX >= 0 && Math.round(beatX) < vp.widthPx) marks.push({
          x: Math.round(beatX), bar, beat, isBar: false, labelled: beatPx >= RULER_LABEL_MIN_SPACING_PX * vp.dpr,
          ...(groups.includes(beat) ? { isGroup: true } : {}),
        });
      }
    }
    // Dense zoom-to-fit views need at most one mark per raster column.
    const nextVisibleBar = barWidth < 1 ? Math.floor(barAtSample(xToSample(pixel + 0.5, vp))) : bar + 1;
    bar = Math.max(bar + 1, nextVisibleBar);
  }
  return marks;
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
    groupPreviews?: ReadonlyMap<string, GroupPreviewRegion[]>,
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
    const clipViewport = { ...vp, heightPx: vp.heightPx - contentY };
    const groupEndX = (end: number) => Math.min(vp.widthPx, sampleToX(end, vp));
    const groupStartX = (start: number) => Math.max(0, sampleToX(start, vp));
    const lanes = tracks.map((track, index) => {
      const previews = groupPreviews?.get(track.track_id)?.filter(({ start, end }) => groupEndX(end) > groupStartX(start)) ?? [];
      return {
        track,
        previews,
        y: trackLayouts ? trackLayouts[index].top * vp.dpr : contentY + index * vp.laneHeightPx,
        clips: [
          ...previews.flatMap(region => region.clips.map(clip => ({ clip, preview: true }))),
          ...track.clips.map(clip => ({ clip, preview: false })),
        ].flatMap(entry => {
          const px = clipToPixels(entry.clip, index, clipViewport);
          return px && px.w > 0 ? [{ ...entry, px }] : [];
        }),
      };
    });
    let visibleGroupBodies = 0;
    let visibleClipBodies = 0;
    let visibleAudioClips = 0;
    let visibleMidiClips = 0;
    let hasPreviewDetails = false;
    for (const lane of lanes) {
      visibleGroupBodies += lane.previews.length;
      for (const { clip, preview } of lane.clips) {
        if (preview) {
          hasPreviewDetails = true;
        } else {
          visibleClipBodies++;
          if (clip.content.type === "audio") visibleAudioClips++;
          if (clip.content.type === "midi" && clip.content.value.notes.length > 0) visibleMidiClips++;
        }
      }
    }
    const bodyQuads = 2 * Math.floor(CLIP_CORNER_RADIUS_PX * vp.dpr) + 1;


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

    // Grid belongs to the lane background: opaque clip fills cover it before notes and peaks.
    const dark = palette.laneBg[0] < 0.5;
    const ink = dark ? 1 : 0;
    const gridMarks = timelineGridMarks(vp);
    const rows = tracks.map((_, i) => ({
      y: trackLayouts ? trackLayouts[i].top * vp.dpr : contentY + i * vp.laneHeightPx,
      h: vp.laneHeightPx,
      bg: i % 2 === 0 ? palette.laneBg : palette.laneSep,
    }));
    const lastLayout = trackLayouts?.at(-1);
    const bottom = lastLayout ? (lastLayout.top + lastLayout.height) * vp.dpr : contentY + rows.length * vp.laneHeightPx;
    rows.push({ y: bottom, h: vp.heightPx - bottom, bg: palette.laneSep });
    const gridBudget = Math.max(0, MAX_QUADS - this.quadCount
      - (visibleClipBodies + visibleGroupBodies) * bodyQuads - visibleAudioClips);
    const maxGridQuad = this.quadCount + Math.min(gridBudget, MAX_QUADS / 4);
    // Keep bar lines ahead of optional beat lines when the quad budget is tight.
    for (const bars of [true, false]) {
      for (const { x, isBar, isGroup } of gridMarks) {
        if (isBar !== bars) continue;
        const amount = isBar ? (dark ? 0.14 : 0.13) : isGroup ? 0.10 : 0.05;
        for (const { y, h, bg } of rows) {
          if (y >= vp.heightPx || h <= 0 || this.quadCount >= maxGridQuad) continue;
          const mix = (value: number) => value + (ink - value) * amount;
          this.pushQuad(x, y, Math.max(1, vp.dpr), h, [mix(bg[0]), mix(bg[1]), mix(bg[2]), 1], vp);
        }
      }
    }
    // Reserve normal clip bodies and waveform space before admitting group previews.
    // Preview details share a frame-wide cap, so overlapping members cannot exhaust it per clip.
    const afterClipBodies = Math.max(0, MAX_QUADS - this.quadCount - visibleClipBodies * bodyQuads);
    let groupBodiesLeft = Math.min(visibleGroupBodies, Math.floor(Math.max(0, afterClipBodies - visibleAudioClips) / bodyQuads));
    const detailSpace = afterClipBodies - groupBodiesLeft * bodyQuads;
    let previewDetailsLeft = hasPreviewDetails ? Math.min(MAX_QUADS / 4,
      Math.floor(Math.max(0, detailSpace - visibleAudioClips) / 2)) : 0;
    const waveformColumnLimit = visibleAudioClips === 0 ? 0 : Math.max(1,
      Math.floor((detailSpace - previewDetailsLeft) / visibleAudioClips));

    // Every normal clip body is drawn after the details of the clips before it, so the
    // details may only spend what is left once the later bodies are reserved. Detailed
    // clips (audio peaks, MIDI notes) then split that remainder fairly; unused share
    // flows on to the following clips.
    let clipBodiesLeft = visibleClipBodies;
    let detailClipsLeft = visibleAudioClips + visibleMidiClips;
    const detailShare = () => {
      const reserved = (clipBodiesLeft + groupBodiesLeft) * bodyQuads + Math.max(0, previewDetailsLeft);
      const available = MAX_QUADS - this.quadCount - reserved;
      return Math.max(1, Math.floor(available / Math.max(1, detailClipsLeft)));
    };

    const drawBody = (x: number, y: number, w: number, h: number, hex: string, selected: boolean, muted: boolean) => {
      const rgb = [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16) / 255);
      const baseColor: RGBA = muted ? palette.clipMuted : [
        selected ? rgb[0] * palette.selectedTint : rgb[0] * palette.clipTint[0] + palette.clipTint[1],
        selected ? rgb[1] * palette.selectedTint : rgb[1] * palette.clipTint[0] + palette.clipTint[1],
        selected ? rgb[2] * palette.selectedTint : rgb[2] * palette.clipTint[0] + palette.clipTint[1],
        1,
      ];
      for (const strip of roundedRectStrips(x, y, w, h, CLIP_CORNER_RADIUS_PX * vp.dpr)) {
        this.pushQuad(strip.x, strip.y, strip.w, strip.h, baseColor, vp);
      }
    };

    for (const { track, previews, clips, y: cy } of lanes) {
      // Paint one opaque group body first; member content must never cover another member's content.
      const bodyY = cy + CLIP_BODY_INSET_PX * vp.dpr;
      const bodyH = Math.max(1, vp.laneHeightPx - 2 * CLIP_BODY_INSET_PX * vp.dpr);
      for (const { start, end } of previews) {
        if (groupBodiesLeft === 0) break;
        groupBodiesLeft--;
        const x = groupStartX(start);
        drawBody(x, bodyY, groupEndX(end) - x, bodyH, resolveTrackColor(track.track_id, trackColors), false, track.mute);
      }
      for (const { clip, preview, px } of clips) {
        if (!preview) {
          drawBody(px.x, bodyY, px.w, bodyH, resolveClipColor(clip.color, track.track_id, trackColors), selectedClipIds.has(clip.clip_id), track.mute);
          clipBodiesLeft--;
        }
        const ownsDetailShare = !preview && (clip.content.type === "audio"
          || (clip.content.type === "midi" && clip.content.value.notes.length > 0));
        const share = ownsDetailShare ? detailShare() : 0;
        if (ownsDetailShare) detailClipsLeft--;

        if (preview && previewDetailsLeft === 0) continue;
        const beforeDetails = this.quadCount;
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
            // Region windows keep a full source pass after a left trim. Use
            // the same phase and tempo map as Timeline's dashed boundaries.
            const passes = clip.region_window?.period ? repeatPasses(clip, vp) : null;
            const firstRepeat = !passes && preview ? Math.max(0, Math.floor((px.x - px.fullX) / periodW)) : 0;
            const lastRepeat = passes?.length ?? (preview ? Math.min(repeats, Math.ceil((px.x + px.w - px.fullX) / periodW)) : repeats);
            const columnsPerRepeat = Math.max(1, Math.floor(
              (preview ? previewDetailsLeft : Math.min(waveformColumnLimit, share)) / (lastRepeat - firstRepeat)));
            const repeatStep = preview ? Math.max(1, Math.ceil((lastRepeat - firstRepeat) / previewDetailsLeft)) : 1;
            for (let repeat = firstRepeat; repeat < lastRepeat; repeat += repeatStep) {
              const columns = preview ? Math.min(columnsPerRepeat, previewDetailsLeft - (this.quadCount - beforeDetails)) : columnsPerRepeat;
              if (columns <= 0) break;
              const pass = passes?.[repeat];
              const repeatX = pass ? sampleToX(pass.start, vp) : px.fullX + repeat * periodW;
              const passWidth = pass ? sampleToX(pass.end, vp) - repeatX : periodW;
              const repeatW = Math.min(passWidth, px.fullX + px.fullW - repeatX);
              if (repeatW <= 0) break;
              const titleInset = preview ? (CLIP_TITLE_HEIGHT_PX + 4) * vp.dpr : 0;
              const bottomInset = preview ? 4 * vp.dpr : 0;
              this.drawPeaks(peak, sourceStart, sourceLength, repeatX, bodyY + titleInset, passWidth,
                Math.max(1, bodyH - titleInset - bottomInset), px.x, Math.min(px.x + px.w, repeatX + repeatW), columns, vp,
                palette.waveform);
              if (!passes && !preview && repeat > 0 && repeatX >= px.x && repeatX <= px.x + px.w) {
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
            const highKey = (minKey + maxKey + span - 1) / 2;
            // Reserve a title band (the HTML clip label) so notes never draw under the name.
            const innerTop = cy + (5 + CLIP_TITLE_HEIGHT_PX + 3) * vp.dpr;
            const innerH = Math.max(4 * vp.dpr, px.h - (13 + CLIP_TITLE_HEIGHT_PX) * vp.dpr);
            const rowH = innerH / span;
            const clipStartX = sampleToX(clipStartSample(clip, vp), vp);
            const clipEndX = sampleToX(clipEndSample(clip, vp), vp);
            const budget = preview ? previewDetailsLeft : share;
            const step = Math.max(1, Math.ceil(notes.length / Math.max(1, budget)));
            for (let i = 0; i < notes.length; i += step) {
              const note = notes[i];
              const noteRange = midiNotePixelRange(clip, note, vp);
              const nx = noteRange.start;
              const nxEnd = noteRange.end;
              const x0 = Math.max(px.x, clipStartX, nx);
              const x1 = Math.min(px.x + px.w, clipEndX, nxEnd);
              if (x1 <= x0) continue;
              const noteHeight = Math.max(vp.dpr, rowH - vp.dpr);
              const ny = innerTop + Math.min(innerH - noteHeight, (highKey - note.key) * rowH);
              this.pushQuad(x0, ny, x1 - x0, noteHeight, palette.midiNote, vp);
            }
          }
        }
        if (preview) previewDetailsLeft -= this.quadCount - beforeDetails;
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
