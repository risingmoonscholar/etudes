#!/usr/bin/env python3
"""Write a release film's sound track from its cues, with etudes-audio.

    scripts/release-film-sound.py CUES.json OUT.wav

CUES.json is what scripts/render-release-film.swift saves from the film page:
{"duration": seconds, "cues": [{"t", "kind", ...}]}, the times every scene
starts, every key is typed, every output line appears and every run ends.
Each sound marks one of those moments; nothing plays that the picture does
not show. The cues become an etudes-audio event stream (absolute times), kit
renders it with the patches in scripts/film-sound/ and its own 808, hat, rim
and tom voices, and room puts it in a small room. Deterministic: the same cues give
the same samples.

kit and room come from ETUDES_AUDIO (a folder holding both binaries, such as
an etudes-audio checkout's target/release) or PATH. OUT.wav.source gets one
line naming what made the sound: the etudes-audio commit when the binaries
sit in a git checkout ("-dirty" if it has changes), else kit's version.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
PATCHES = HERE / "film-sound"

# The score, in D. Home is D major: the slate, the headline, the terminal and
# the closing card. Each tool has its own key, a step around the circle of
# fifths from home, and the parts come in the film's order (alphabetical), so
# the sharps climb: G (one), E minor (one), B minor (two), A (three). A is the
# dominant, and its card holds an A7 that the closing card resolves to D.
HOME = "D"
CHORDS = {
    "slate":    ["D3", "A3", "E4", "F#4"],
    "headline": ["B2", "F#3", "D4", "A4"],
    "terminal": ["G2", "D3", "B3", "F#4"],
    "end":      ["D3", "A3", "F#4", "E5"],
}
# tool: (key, the chord its card holds)
TOOL_KEYS = {
    "pack":   ("G",  ["G2", "D3", "B3", "F#4"]),   # Gmaj7
    "stash":  ("Em", ["E2", "B2", "G3", "D4"]),    # Em7: the quiet one, it hides things
    "sweep":  ("Bm", ["B2", "F#3", "D4", "A4"]),   # Bm7
    "unpack": ("A",  ["A2", "E3", "C#4", "G4"]),   # A7, the dominant: it wants D
}
# A tool this table does not know yet takes the next of these.
SPARE_KEYS = [("F#m", ["F#2", "C#3", "A3", "E4"]), ("E", ["E2", "B2", "G#3", "D4"])]

# The etudes motif: the 5th below the tonic, the leading tone, the tonic;
# short, short, long. A tool's card plays the first two in its own key and
# stops on the leading tone. Only the closing card plays the third, in D.
MOTIF = [-5, -1, 0]          # semitones from the tonic
MOTIF_STEP = 0.26            # seconds between its notes
NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"]


def note_name(midi):
    return f"{NAMES[midi % 12]}{midi // 12 - 1}"


def motif(key, count, near=74):
    """The motif's first COUNT notes in KEY ("A", "Em"), its tonic the nearest to NEAR (D5)."""
    tonic = NAMES.index(key.rstrip("m"))
    tonic += 12 * round((near - tonic) / 12)
    return [note_name(tonic + n) for n in MOTIF[:count]]


TARGET_LUFS = -20.0
TOOL_BELLS = ["D5", "E5", "F#5", "A5"]


def tool(name):
    folder = os.environ.get("ETUDES_AUDIO")
    path = Path(folder) / name if folder else shutil.which(name)
    if not path or not Path(path).is_file():
        raise SystemExit(f"FAIL {name} not found: set ETUDES_AUDIO to a folder holding the etudes-audio "
                         "binaries (kit, room), such as an etudes-audio checkout's target/release")
    return str(path)


def source(kit):
    """The etudes-audio commit the binaries were built from, or kit's version."""
    folder = Path(kit).parent
    head = subprocess.run(["git", "-C", str(folder), "rev-parse", "HEAD"], capture_output=True, text=True)
    if head.returncode == 0:
        dirty = subprocess.run(["git", "-C", str(folder), "status", "--porcelain", "--untracked-files=no"],
                               capture_output=True, text=True).stdout.strip()
        return f"etudes-audio {head.stdout.strip()}{'-dirty' if dirty else ''}"
    version = subprocess.run([kit, "--version"], capture_output=True, text=True).stdout.strip()
    return f"etudes-audio {version or 'kit of unknown version'}"


def wobble(n, low, high):
    """A fixed, even spread for the nth key, so typing does not sound like a machine gun."""
    return low + (high - low) * ((n * 0.618034) % 1.0)


def events(film):
    duration, cues = film["duration"], film["cues"]
    out = []

    def add(t, channel, note, vel, dur):
        out.append((max(t, 0.0), channel, note, vel, dur))

    scenes = [c for c in cues if c["kind"] in ("slate", "headline", "terminal", "part", "end")]
    # The closing chord lands with the motif's last note; the chord before it
    # holds through the first two.
    landing = 2 * MOTIF_STEP
    spare = iter(SPARE_KEYS * 8)
    keys = {}
    for i, c in enumerate(scenes):
        k = c["kind"]
        end = scenes[i + 1]["t"] if i + 1 < len(scenes) else duration
        if i + 1 < len(scenes) and scenes[i + 1]["kind"] == "end":
            end += landing
        start = c["t"] + (landing if k == "end" else 0.0)
        if k == "part":
            name = c.get("tool", "")
            if name not in keys:
                keys[name] = TOOL_KEYS.get(name) or next(spare)
            key, chord = keys[name]
            for j, note in enumerate(motif(key, 2)):
                add(c["t"] + 0.05 + j * MOTIF_STEP, "bell", note, 0.24, 0.3 if j == 0 else 0.8)
        else:
            chord = CHORDS[k]
        if k == "end":
            for j, note in enumerate(motif(HOME, 3)):
                add(c["t"] + j * MOTIF_STEP, "bell", note, 0.34 if j < 2 else 0.42, 0.22 if j < 2 else 1.4)
            add(start, "bell", motif(HOME, 3, near=62)[2], 0.3, 1.4)    # and the D an octave down
            add(start, "808", HOME + "1", 0.2, 1.6)
        quiet = 0.22 if k in ("terminal", "part") else 0.35
        # The pad overlaps the next chord a little; its release carries the join.
        hold = end - start + (0.0 if k == "end" else 0.3)
        if k == "end":
            hold = max(end - start - 1.8, 0.5)
        for note in chord:
            add(start, "pad", note, quiet, hold)
        if k in ("slate", "part"):
            add(c["t"], "808", chord[0][:-1] + "1", 0.14, 1.2)
        if k == "slate":
            add(c["t"] + 0.05, "bell", chord[-1][:-1] + "5", 0.35, 0.4)

    tools = 0
    for n, c in enumerate(cues):
        k = c["kind"]
        if k == "tool":
            add(c["t"], "bell", TOOL_BELLS[tools % len(TOOL_BELLS)], 0.22, 0.3)
            tools += 1
        elif k == "key":
            add(c["t"], "hat", "-", wobble(n, 0.05, 0.10), 0.03)
        elif k == "line":
            add(c["t"], "rim", "-", 0.07, 0.03)
            if c.get("held"):
                add(c["t"], "bell", "D6", 0.22, 0.6)
        elif k == "done":
            if c.get("exit") != 0:
                add(c["t"], "tom", "D2", 0.3, 0.4)
            elif c.get("undo"):
                add(c["t"], "bell", "A4", 0.2, 0.3)
                add(c["t"] + 0.12, "bell", "D5", 0.24, 0.5)
            elif not c.get("side"):
                add(c["t"], "bell", "A5", 0.12, 0.3)
    out.sort()
    lines = ["# etudes-audio-events v1", "tempo 60", "param 808 decay=1.6 drive=2",
             "# time      channel   note  vel   dur       glide"]
    lines += [f"{t:.6f}  {ch:<8}  {note:<4}  {vel:.2f}  {dur:.6f}  0.000000" for t, ch, note, vel, dur in out]
    return "\n".join(lines) + "\n"


def main(argv):
    if len(argv) != 3:
        print(__doc__.strip().splitlines()[2].strip(), file=sys.stderr)
        return 2
    film = json.loads(Path(argv[1]).read_text(encoding="utf-8"))
    kit, room = tool("kit"), tool("room")
    with tempfile.TemporaryDirectory(prefix="etudes-film-sound.") as tmp:
        stream = Path(tmp) / "film.events"
        stream.write_text(events(film), encoding="utf-8")
        dry = Path(tmp) / "dry.wav"
        subprocess.run([kit, "render", str(stream), "--output", str(dry),
                        "--patch", f"pad={PATCHES / 'pad.patch'}",
                        "--patch", f"bell={PATCHES / 'bell.patch'}"], check=True)
        wet = Path(tmp) / "wet.wav"
        subprocess.run([room, "put", str(dry), "in", "bedroom", "--output", str(wet)], check=True,
                       stdout=subprocess.DEVNULL)
        # Level it for a web video: measure the loudness, move it to TARGET_LUFS,
        # hold true peaks under -1.5 dBFS, and end it with the picture.
        measured = subprocess.run(["ffmpeg", "-hide_banner", "-nostats", "-i", str(wet), "-af", "ebur128",
                                   "-f", "null", "-"], capture_output=True, text=True, check=True).stderr
        loudness = float(re.findall(r"I:\s+(-?[\d.]+) LUFS", measured)[-1])
        gain = TARGET_LUFS - loudness
        end = film["duration"]
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-i", str(wet), "-af",
                        f"highpass=f=30,volume={gain:.2f}dB,alimiter=limit=0.84:level=false,"
                        f"afade=t=out:st={max(end - 1.5, 0):.3f}:d=1.5", "-t", f"{end:.3f}",
                        "-ar", "48000", "-c:a", "pcm_s16le", argv[2]], check=True)
        print(f"..   {len(film['cues'])} cues, measured {loudness:.1f} LUFS, gain {gain:+.1f} dB")
    made_by = source(kit)
    Path(argv[2] + ".source").write_text(made_by + "\n", encoding="utf-8")
    print(f"ok   wrote {argv[2]} ({made_by})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
