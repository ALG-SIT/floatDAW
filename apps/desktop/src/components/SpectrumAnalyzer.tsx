import { useI18n } from "../i18n";
import React, { useEffect, useRef, useState } from "react";
import { MasterSpectrumView } from "../types";

import { useMeteringStore } from "../meteringStore";

interface SpectrumAnalyzerProps {
  width?: number;
  height?: number;
  /** Size the canvas to its container (ResizeObserver) instead of fixed width/height. */
  fluid?: boolean;
}

export default function SpectrumAnalyzer({ width: fixedWidth = 220, height: fixedHeight = 120, fluid = false }: SpectrumAnalyzerProps) {
  const { t } = useI18n();
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const [measured, setMeasured] = useState<{ w: number; h: number } | null>(null);
  useEffect(() => {
    const el = wrapperRef.current;
    if (!fluid || !el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(entries => {
      const box = entries[0]?.contentRect;
      if (!box) return;
      const w = Math.floor(box.width);
      const h = Math.floor(box.height);
      setMeasured(prev => (prev && prev.w === w && prev.h === h ? prev : { w, h }));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [fluid]);
  const width = fluid && measured ? Math.max(1, measured.w) : fixedWidth;
  const height = fluid && measured ? Math.max(1, measured.h) : fixedHeight;
  const data = useMeteringStore().spectrum;
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const palette = getComputedStyle(canvas);
    const color = (name: string) => palette.getPropertyValue(name).trim();

    // Clear canvas
    ctx.clearRect(0, 0, width, height);

    // Background color
    ctx.fillStyle = color("--surface-1");
    ctx.fillRect(0, 0, width, height);

    // Draw grid lines
    ctx.strokeStyle = color("--line-soft");
    ctx.lineWidth = 1;
    
    // Frequency grid: 100Hz, 1kHz, 10kHz
    const gridFreqs = [100, 1000, 10000];
    const minF = 20;
    const maxF = 20000;

    gridFreqs.forEach(f => {
      const x = width * (Math.log10(f / minF) / Math.log10(maxF / minF));
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, height);
      ctx.stroke();

      // Draw text label
      ctx.fillStyle = color("--text-secondary");
      ctx.font = "10px system-ui, sans-serif";
      let text = `${f}Hz`;
      if (f >= 1000) text = `${f/1000}kHz`;
      // Keep the label inside the canvas: flip to the left of the grid line
      // when it would be clipped by the right edge (e.g. "10kHz").
      const textWidth = ctx.measureText(text).width;
      if (x + 2 + textWidth > width) {
        ctx.textAlign = "right";
        ctx.fillText(text, x - 2, height - 4);
        ctx.textAlign = "left";
      } else {
        // Keep the label inside the canvas: flip to the left of the grid line
      // when it would be clipped by the right edge (e.g. "10kHz").
      const textWidth = ctx.measureText(text).width;
      if (x + 2 + textWidth > width) {
        ctx.textAlign = "right";
        ctx.fillText(text, x - 2, height - 4);
        ctx.textAlign = "left";
      } else {
        ctx.fillText(text, x + 2, height - 4);
      }
      }
    });

    // dB grid: -12, -24, -48, -72 dB
    const gridDbs = [-12, -24, -48, -72];
    const minDb = -90;
    const maxDb = 0;
    gridDbs.forEach(db => {
      const y = height * (db / minDb);
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(width, y);
      ctx.stroke();

      ctx.fillStyle = color("--text-secondary");
      ctx.font = "10px system-ui, sans-serif";
      ctx.fillText(`${db}dB`, 2, y - 2);
    });

    if (!data || !data.magnitudes_db || data.magnitudes_db.length === 0) {
      // Draw idle line
      ctx.strokeStyle = color("--line");
      ctx.beginPath();
      ctx.moveTo(0, height);
      ctx.lineTo(width, height);
      ctx.stroke();
      return;
    }

    const { bin_hz, magnitudes_db } = data;

    // Draw spectrum curve
    ctx.beginPath();
    ctx.lineWidth = 2;
    
    // Create gradient for the spectrum line
    const gradient = ctx.createLinearGradient(0, 0, 0, height);
    gradient.addColorStop(0, color("--accent"));
    gradient.addColorStop(0.5, color("--accent"));
    gradient.addColorStop(1, color("--accent"));
    ctx.strokeStyle = gradient;

    let first = true;

    // Map each pixel column to a frequency and find the corresponding magnitude
    for (let x = 0; x < width; x++) {
      // Calculate frequency for this X coordinate (logarithmic scale)
      const pct = x / width;
      const freq = minF * Math.pow(maxF / minF, pct);

      // Find the FFT bin index
      const binIdx = freq / bin_hz;
      const binFloor = Math.floor(binIdx);
      const binCeil = Math.ceil(binIdx);
      
      // Interpolate magnitude
      let dbVal = minDb;
      if (binFloor < magnitudes_db.length) {
        const valFloor = magnitudes_db[binFloor];
        const valCeil = binCeil < magnitudes_db.length ? magnitudes_db[binCeil] : valFloor;
        const ratio = binIdx - binFloor;
        dbVal = valFloor + (valCeil - valFloor) * ratio;
      }

      // Map dB to Y coordinate
      // dbVal is normally negative (e.g. -40dB). 0dB is top, minDb is bottom.
      const clampedDb = Math.max(minDb, Math.min(maxDb, dbVal));
      const y = height * ((clampedDb - maxDb) / (minDb - maxDb));

      if (first) {
        ctx.moveTo(x, y);
        first = false;
      } else {
        ctx.lineTo(x, y);
      }
    }

    ctx.stroke();

    // Fill under the curve
    ctx.lineTo(width, height);
    ctx.lineTo(0, height);
    ctx.closePath();
    const fillGradient = ctx.createLinearGradient(0, 0, 0, height);
    fillGradient.addColorStop(0, color("--accent-soft"));
    fillGradient.addColorStop(1, color("--surface-1"));
    ctx.fillStyle = fillGradient;
    ctx.fill();

  }, [data, width, height]);

  return (
    <div ref={wrapperRef} className={`spectrum-analyzer-wrapper${fluid ? " fluid" : ""}`}>
      <canvas
        ref={canvasRef}
        role="img" aria-label={t("metering.spectrum")}
        width={width}
        height={height}
        style={fluid ? { display: "block" } : { width: `${width}px`, height: `${height}px`, display: "block" }}
      />
    </div>
  );
}
