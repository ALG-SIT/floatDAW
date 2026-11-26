import type { ComponentType } from "react";
import type { DrumEditorTrack, PluginEditorMediaSlot, PluginEditorParameter } from "../../types";
import { EQ_PARAMS, EqDevice } from "./EqDevice";
import { COMPRESSOR_PARAMS, CompressorDevice, GATE_PARAMS, GateDevice, LIMITER_PARAMS, LimiterDevice } from "./DynamicsDevices";
import { CHORUS_PARAMS, ChorusDevice, SATURATOR_PARAMS, SaturatorDevice } from "./ToneDevices";
import { DELAY_PARAMS, DelayDevice, REVERB_PARAMS, ReverbDevice } from "./SpaceDevices";
import { DRUM_PARAMS, DrumDevice } from "./DrumDevice";
import { SAMPLER_PARAMS, SamplerDevice } from "./SamplerDevice";
import { PREAMP_PARAMS, PreampDevice } from "./PreampDevice";
import { PhysicalDevice } from "./PhysicalDevice";
import { SynthEditorDevice } from "./SynthEditorDevice";
import { useDeviceController, type ParamValues, type DeviceController } from "./useDeviceController";
import { useEditorMeters, type DeviceMeters } from "./useEditorMeters";
import "./devices.css";
import { DeviceFrame } from "./DeviceFrame";

/**
 * What every graphical device receives. Devices that play no media and need no
 * instance of their own simply ignore the fields beyond `ctl` and `meters`.
 */
export interface DeviceProps {
  ctl: DeviceController;
  pluginId: string;
  parameters: readonly PluginEditorParameter[];
  meters: DeviceMeters;
  sampleRate: number;
  noteRange?: readonly [number, number] | null;
  /** Instance this device edits, for commands addressed to it directly. */
  instanceId: string;
  /** ADR-0090 media slots, one entry per pad or zone; null where empty. */
  mediaSlots: readonly (PluginEditorMediaSlot | null)[];
  /** Whether this host may open a file dialog and load an arbitrary path. */
  canLoadFiles: boolean;
  drumTrack?: DrumEditorTrack;
}

type DeviceComponent = ComponentType<DeviceProps>;

interface DeviceEntry {
  /** Parameters the graphical layout depends on; missing ones fall back to the generic grid. */
  required: readonly string[];
  component: DeviceComponent;
}

const DEVICES: Record<string, DeviceEntry> = {
  "float.piano": { required: ["model"], component: PhysicalDevice },
  "float.epiano": { required: ["model"], component: PhysicalDevice },
  "float.pluck": { required: ["model"], component: PhysicalDevice },
  "float.strings": { required: ["model"], component: PhysicalDevice },
  "float.winds": { required: ["model"], component: PhysicalDevice },
  "float.brass": { required: ["model"], component: PhysicalDevice },
  "float.mallets": { required: ["model"], component: PhysicalDevice },
  "float.preamp": { required: PREAMP_PARAMS, component: PreampDevice },
  "float.eq": { required: EQ_PARAMS, component: EqDevice },
  "float.comp": { required: COMPRESSOR_PARAMS, component: CompressorDevice },
  "float.limiter": { required: LIMITER_PARAMS, component: LimiterDevice },
  "float.gate": { required: GATE_PARAMS, component: GateDevice },
  "float.saturator": { required: SATURATOR_PARAMS, component: SaturatorDevice },
  "float.chorus": { required: CHORUS_PARAMS, component: ChorusDevice },
  "float.delay": { required: DELAY_PARAMS, component: DelayDevice },
  "float.reverb": { required: REVERB_PARAMS, component: ReverbDevice },
  // The synth editor supplies documented defaults for anything not reported.
  "float.synth": { required: [], component: SynthEditorDevice },
  "float.drums": { required: DRUM_PARAMS, component: DrumDevice },
  "float.sampler": { required: SAMPLER_PARAMS, component: SamplerDevice },
};

/**
 * Returns the graphical device for an exact built-in plug-in, or null when the
 * instance is foreign, unknown, or does not report the parameters the layout needs.
 */
export function resolveBuiltinDevice(backend: string, pluginId: string, parameters: readonly PluginEditorParameter[]): DeviceComponent | null {
  const lower = (backend || "").toLowerCase();
  if (lower !== "builtin" && lower !== "built_in") return null;
  const entry = DEVICES[(pluginId || "").toLowerCase().replace(/^builtin:/, "")];
  if (!entry) return null;
  const reported = new Set(parameters.map((parameter) => parameter.id));
  return entry.required.every((id) => reported.has(id)) ? entry.component : null;
}

export interface BuiltinDeviceHostProps {
  instanceId: string;
  pluginId: string;
  sampleRate: number;
  noteRange?: readonly [number, number] | null;
  device: DeviceComponent;
  enabled: boolean;
  powerPending: boolean;
  onSetEnabled: (enabled: boolean) => void;
  name: string;
  onClose: () => void;
  parameters: readonly PluginEditorParameter[];
  onCommit: (values: ParamValues) => Promise<boolean>;
  onPreview: (id: string, value: number) => Promise<unknown>;
  /** Poll interval for live meters; tests may disable polling with 0. */
  meterIntervalMs?: number;
  /** ADR-0090 media slots reported for this instance. */
  mediaSlots?: readonly (PluginEditorMediaSlot | null)[];
  /**
   * Whether this host may load a file the user picks.
   *
   * False in a detached editor window, whose capability deliberately withholds
   * arbitrary filesystem access; the bundled kit stays available there.
   */
  canLoadFiles?: boolean;
  drumTrack?: DrumEditorTrack;
}

export function BuiltinDeviceHost({ instanceId, pluginId, sampleRate, noteRange, device: Device, enabled, powerPending, onSetEnabled, name, onClose, parameters, onCommit, onPreview, meterIntervalMs = 50, mediaSlots = [], canLoadFiles = false, drumTrack }: BuiltinDeviceHostProps) {
  const ctl = useDeviceController({ parameters, onCommit, onPreview });
  const meters = useEditorMeters(instanceId, meterIntervalMs > 0, Device === PhysicalDevice ? Math.max(120, meterIntervalMs) : meterIntervalMs);
  const instrument = Device === PhysicalDevice || Device === DrumDevice || Device === SamplerDevice || Device === SynthEditorDevice;
  return (
    <DeviceFrame name={name} enabled={enabled} powerPending={powerPending} onSetEnabled={onSetEnabled} onClose={onClose} instrument={instrument} meters={meters} hasOwnOutputMeter={Device === DrumDevice}>
      <Device ctl={ctl} pluginId={pluginId} parameters={parameters} meters={meters} sampleRate={sampleRate} noteRange={noteRange} instanceId={instanceId} mediaSlots={mediaSlots} canLoadFiles={canLoadFiles} drumTrack={drumTrack} />
    </DeviceFrame>
  );
}
