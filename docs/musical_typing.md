# Musical Typing

Open **View → Musical Typing**, the Commands palette's View group, or **Cmd/Ctrl+Shift+K**. Cmd/Ctrl+K remains the Commands palette shortcut. This is a draggable, non-modal panel; closing it releases all notes. Its open state survives reloads via local storage.

The selected track's first enabled instrument receives the notes. With no enabled instrument the panel shows a disabled hint. The physical US keyboard positions are labeled on the keyboard:

- A S D F G H J K L ; ' — white keys, starting at C4.
- W E T Y U O P — black keys.
- Z/X — octave down/up (C−1 through C8; the highest mapped pitch is MIDI 125).
- C/V — velocity down/up by 8 (1–127; initially 96).
- Hold Tab — sustain. The panel also has a sustain toggle.
- Pointer down/up on a key plays/releases it; Enter can play a focused on-screen key.

While open, unmodified mapped keys are consumed in the capture phase anywhere in the app, before piano-roll/editor shortcuts. Unmapped keys, Space transport, and modifier shortcuts pass through. Shift-modified keys pass through too. Inputs, textareas, selects, editable content, modal dialogs, and IME composition never play notes. Entering text/IME, window blur, hidden document, closing/unmounting, selected track/instrument changes, recording-route changes, and octave changes release held and sustained notes. Key repeat never retriggers a note or changes octave/velocity repeatedly.

## Recording

Use **Use as MIDI input** on a selected MIDI track, then start recording with **R** or the normal Record button. This arms the existing `midi-inject` source with zero count-in, not a hardware MIDI port. Musical Typing does not silently replace an already active hardware/audio recording source. Only a matching selected/armed track and active `midi-inject` take captures typing; other tracks remain audition-only.

Outside recording each press/release calls the existing `trigger_instrument_note` once (velocity zero is note-off). During a matching take it calls `inject_midi` once instead. `at_ms` and `sample_offset` are null so the existing backend monotonic input clock timestamps arrivals. That recording source already forwards live monitoring to the armed instrument and commits notes as an undoable MIDI clip when recording stops; duplicating audition IPC would double notes. Sustain is represented by delayed note-off, so the recorded note lengths match what was held.

The input-setup button intentionally sets zero count-in: the existing automation injection source treats supplied offsets as take-relative and has different count-in semantics from hardware MIDI. Do not enable count-in for this source. This feature does not add a new capture clock or recording subsystem. Native plugin-editor windows do not forward computer-keyboard note input to this React panel; return focus to the main app to play.
