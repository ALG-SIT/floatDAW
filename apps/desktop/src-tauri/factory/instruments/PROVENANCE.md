# Float Starters — factory sampler instruments

Eight instruments bundled with Float DAW and loadable into `float.sampler` from
the sampler device's **Starter instruments** row. Seven are multisampled: the
same instrument recorded at three pitches, so no key is far from a root.

## Licence

Every file is **CC0 1.0 (public domain dedication)**:
<https://creativecommons.org/publicdomain/zero/1.0/>. No attribution is
required; the provenance below is recorded because knowing where a file came
from is worth more than the licence obliges.

## Sources

**FreePats** (<https://freepats.zenvoid.org/>) supplies the seven instruments.
FreePats publishes each sound bank under its own licence — several are GPL or
CC-BY — so only its CC0 banks were taken, and the CC0 statement of each one is
recorded below. The steel-string guitar, for one, is GPL and was therefore not
used.

**Sonic Pi** (<https://github.com/sonic-pi-net/sonic-pi>, `etc/samples`) supplies
the drone. Its `etc/samples/README.md` places every sample in the public domain
under CC0; the bundled drum kit comes from the same place.

| Instrument | Zones | Bank | Bank licence |
| --- | --- | --- | --- |
| Piano | 3 | Upright Piano KW (small), FreePats | CC0 (`cc0.txt` in the bank) |
| Nylon Guitar | 3 | Spanish Classical Guitar, FreePats | CC0 (`cc0.txt` in the bank) |
| Electric Guitar | 3 | EGuitar FSBS Clean, bridge (small), FreePats | CC0 (`LICENSE.txt` in the bank) |
| Electric Bass | 3 | Finger Bass YR, FreePats | CC0 (`LICENSE.txt` in the bank) |
| Harp | 3 | Concert Harp (small), FreePats | CC0 (stated on its page) |
| Clarinet | 3 | Clarinet 1, FreePats | CC0 (stated on its page) |
| Xylophone | 3 | Xylophone, medium mallets, FreePats | CC0 (stated on its page) |
| Drone | 1 | `ambi_drone`, Sonic Pi | CC0 |

## Processing

The piano, both guitars, the bass and the drone are the **unmodified original
files**. The harp, clarinet and xylophone banks ship as WAV; those files were
converted to FLAC with `afconvert -f flac -d flac`, which is lossless and
changes no sample value. Nothing was trimmed, normalized, re-pitched or
filtered.

## Selection: one note, held

A sampler key has to be one note. A file holding a phrase or a chord arrives
transposed as a phrase or a chord, which is not what pressing a key should do,
and a name alone does not say which a file is — an earlier version of this set
shipped `guit_harmonics` (five separate attacks, E3→E4→B4→E5→B5) and
`ambi_piano` (a low piano whose fundamental sits at F1, in the bass register).

Every candidate was therefore screened before it was chosen:

- **Attack count**, from peaks in a 30 ms RMS envelope. More than one attack
  means a phrase, and the file was rejected.
- **Pitch over time**, tracked across the whole file. A single note holds one
  pitch; a chord or a phrase wanders. This is what removed `ambi_choir` (a sung
  chord drifting A3 → G#3 → A2 → G#2 → F#2).
- **Register**, so an instrument's three zones sit apart and the set covers more
  than one octave of the keyboard.

## Root notes

Each bank names its notes, and that naming is treated as documentation to be
checked rather than trusted. For every file the sounding pitch was measured
here: the spectrum was scored against the harmonic series of the named note and
of the octaves either side of it, the best-fitting octave taken, and the
remaining offset read from the strongest harmonic peak. The zone's root note is
the note that wins; the offset is carried by the zone's own `tune` control
rather than by editing the file.

The check earned itself twice. A xylophone sounds an octave above its written
pitch, and the bank names files by written pitch, so `C4_ff` sounds C5 — the
measurement caught all three zones. The piano's bottom note is 15 cents flat and
the clarinet's middle note 19 cents sharp, which is more than enough to hear
against another instrument.

| Instrument | File | Named | Sounding root | Offset | `tune` |
| --- | --- | --- | --- | --- | --- |
| Piano | `piano_low` | F#2 | F#2 (42) | −15 cents | +0.15 |
| Piano | `piano_mid` | F#4 | F#4 (66) | −0.5 cents | +0.01 |
| Piano | `piano_high` | F#6 | F#6 (90) | −7 cents | +0.07 |
| Nylon Guitar | `nylon_low` | E2 | E2 (40) | −1 cent | +0.01 |
| Nylon Guitar | `nylon_mid` | E3 | E3 (52) | +4 cents | −0.04 |
| Nylon Guitar | `nylon_high` | E4 | E4 (64) | 0 cents | 0.00 |
| Electric Guitar | `eguitar_low` | A2 | A2 (45) | +2 cents | −0.02 |
| Electric Guitar | `eguitar_mid` | E3 | E3 (52) | +1 cent | −0.01 |
| Electric Guitar | `eguitar_high` | G4 | G4 (67) | −2 cents | +0.02 |
| Electric Bass | `bass_low` | E1 | E1 (28) | +2 cents | −0.02 |
| Electric Bass | `bass_mid` | A1 | A1 (33) | +3 cents | −0.03 |
| Electric Bass | `bass_high` | D2 | D2 (38) | −4 cents | +0.04 |
| Harp | `harp_low` | D2 | D2 (38) | −2 cents | +0.02 |
| Harp | `harp_mid` | D4 | D4 (62) | −13 cents | +0.13 |
| Harp | `harp_high` | D6 | D6 (86) | −7 cents | +0.08 |
| Clarinet | `clarinet_low` | D3 | D3 (50) | +6 cents | −0.06 |
| Clarinet | `clarinet_mid` | D4 | D4 (62) | +19 cents | −0.19 |
| Clarinet | `clarinet_high` | D5 | D5 (74) | +10 cents | −0.10 |
| Xylophone | `xylophone_low` | C4 | **C5 (72)** | +14 cents | −0.14 |
| Xylophone | `xylophone_mid` | C5 | **C6 (84)** | +14 cents | −0.14 |
| Xylophone | `xylophone_high` | C6 | **C7 (96)** | +16 cents | −0.16 |
| Drone | `drone` | — | C3 (48) | +16 cents | −0.16 |

## Levels

Recordings from different banks arrive at different levels. Each instrument was
played at its own middle root through a headless engine, the master output
captured and its peak measured (`floatctl … capture` plus
`float-audio-lab analyze`), and the zone `gain_db` set to bring that peak to
−10.5 dBFS. As with tuning, the correction is a control the person can see and
change, not an edit to the file.

| Instrument | Peak before | `gain_db` | Peak after |
| --- | --- | --- | --- |
| Piano | 0.314 | −0.4 | 0.300 |
| Nylon Guitar | 0.310 | −0.3 | 0.300 |
| Electric Guitar | 0.314 | −0.4 | 0.299 |
| Electric Bass | 0.310 | −0.3 | 0.300 |
| Harp | 0.314 | −0.4 | 0.300 |
| Clarinet | 0.325 | −0.7 | 0.300 |
| Xylophone | 0.308 | −0.2 | 0.301 |
| Drone | 0.153 | +5.8 | 0.299 |
