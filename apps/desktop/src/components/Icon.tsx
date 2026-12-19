import { Terminal, TriangleAlert } from "lucide-react";
import {
  UserRound, AlertCircle, ArrowLeftRight, ArrowUpDown, ChevronDown, ChevronUp, Gauge, ArrowDown, ArrowRight, ArrowUp, AudioLines,
  ChartNoAxesCombined, Check, ChevronLeft, ChevronRight, RotateCw, Circle, Clock, Copy, Disc, Download, FileInput, Keyboard, Scissors, Ellipsis, FileAudio, FolderOpen, Home, Info, KeyboardMusic, LayoutTemplate,
  Loader2, Magnet, Maximize2, MessageSquare, Metronome, Minimize2, Minus, MousePointer2, Music2, PanelLeft, PanelLeftClose, PanelRight, PanelRightClose, PanelBottom,
  Pencil, Play, Plus, Power, Redo2, RefreshCw, Repeat2, Save, Search, Settings,
  SendHorizontal, SkipBack, SlidersHorizontal, Square, Target, Trash2, Undo2, X,
} from "lucide-react";

const icons = {
  chevronLeft: ChevronLeft, chevronRight: ChevronRight, rotate: RotateCw, circle: Circle,
  resizeHorizontal: ArrowLeftRight, resizeVertical: ArrowUpDown,
  terminal: Terminal, triangle: TriangleAlert, user: UserRound, alert: AlertCircle, chevronDown: ChevronDown, chevronUp: ChevronUp, tempo: Gauge, arrowDown: ArrowDown, arrowRight: ArrowRight, arrowUp: ArrowUp, audio: AudioLines,
  automation: ChartNoAxesCombined, check: Check, record: Circle, recent: Clock, sample: Disc, more: Ellipsis, tempoLane: Music2,
  fileAudio: FileAudio, folderOpen: FolderOpen, home: Home, info: Info, instrument: KeyboardMusic, template: LayoutTemplate,
  loader: Loader2, snap: Magnet, expand: Maximize2, collapse: Minimize2, partner: MessageSquare, metronome: Metronome, minus: Minus,
  select: MousePointer2, sidebar: PanelLeft, sidebarClose: PanelLeftClose, sidebarRight: PanelRight, sidebarRightClose: PanelRightClose, panelBottom: PanelBottom, draw: Pencil, play: Play, plus: Plus, power: Power,
  redo: Redo2, refresh: RefreshCw, loop: Repeat2, save: Save, search: Search, settings: Settings,
  cut: Scissors, copy: Copy, keyboard: Keyboard, importFile: FileInput, exportFile: Download,
  send: SendHorizontal, start: SkipBack, mix: SlidersHorizontal, stop: Square, target: Target, delete: Trash2, undo: Undo2, close: X,
} as const;
export type IconName = keyof typeof icons;


/** Decorative glyph. The surrounding control owns its localized accessible name. */
export function Icon({ name, size = 16 }: { name: IconName; size?: number }) {
  const Glyph = icons[name];
  const filled = name === "play" || name === "stop" || name === "record";
  return <Glyph className="ui-icon" data-icon={name} size={size} strokeWidth={1.75}
    fill={filled ? "currentColor" : "none"} aria-hidden="true" focusable="false" />;
}
