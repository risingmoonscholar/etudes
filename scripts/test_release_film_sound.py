"""The film's score: every sound marks a moment the picture shows."""
import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def load():
    spec = importlib.util.spec_from_file_location("release_film_sound", ROOT / "scripts/release-film-sound.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


FILM = {"duration": 20.0, "cues": [
    {"t": 0, "kind": "slate"}, {"t": 2.0, "kind": "headline"}, {"t": 2.9, "kind": "tool"},
    {"t": 5.0, "kind": "terminal"}, {"t": 5.5, "kind": "key"}, {"t": 5.6, "kind": "key"},
    {"t": 6.0, "kind": "line", "held": False}, {"t": 6.2, "kind": "line", "held": True},
    {"t": 6.4, "kind": "done", "exit": 0, "undo": False},
    {"t": 7.0, "kind": "done", "exit": 0, "undo": True},
    {"t": 8.0, "kind": "done", "exit": 2, "undo": False},
    {"t": 10.0, "kind": "part", "tool": "pack"}, {"t": 12.0, "kind": "part", "tool": "unpack"},
    {"t": 16.0, "kind": "end"},
]}


def rows(stream):
    out = []
    for line in stream.splitlines():
        if line and not line.startswith(("#", "tempo", "param")):
            t, ch, note, vel, dur, glide = line.split()
            out.append((float(t), ch, note, float(vel), float(dur)))
    return out


class ScoreTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load()

    def test_the_stream_is_an_etudes_audio_event_stream(self):
        self.assertTrue(self.mod.events(FILM).startswith("# etudes-audio-events v1\n"))

    def test_the_same_cues_give_the_same_stream(self):
        self.assertEqual(self.mod.events(FILM), self.mod.events(FILM))

    def test_every_sound_starts_on_a_cue(self):
        cue_times = {c["t"] for c in FILM["cues"]}
        for t, ch, *_ in rows(self.mod.events(FILM)):
            # Bells after a scene change ring 50 ms in, the undo's second note 120 ms,
            # and the motif's notes MOTIF_STEP apart.
            step = self.mod.MOTIF_STEP
            offsets = (0, 0.05, 0.12, step, 2 * step, 0.05 + step)
            self.assertTrue(any(abs(t - c - d) < 1e-6 for c in cue_times for d in offsets),
                            f"{ch} at {t} marks no cue")

    def test_nothing_rings_past_the_film(self):
        for t, ch, note, vel, dur in rows(self.mod.events(FILM)):
            self.assertLessEqual(t + dur, FILM["duration"] + 0.31, f"{ch} {note} at {t}")

    def test_each_key_and_line_has_its_sound(self):
        events = rows(self.mod.events(FILM))
        self.assertEqual(sum(1 for e in events if e[1] == "hat"), 2)
        self.assertEqual(sum(1 for e in events if e[1] == "rim"), 2)

    def test_a_failed_run_and_an_undo_sound_different(self):
        events = rows(self.mod.events(FILM))
        self.assertEqual([e[2] for e in events if e[1] == "tom"], ["D2"])
        self.assertEqual([e[2] for e in events if 7.0 <= e[0] <= 7.2 and e[1] == "bell"], ["A4", "D5"])

    def test_each_tool_plays_in_its_own_key(self):
        events = rows(self.mod.events(FILM))
        chord = lambda at: sorted(e[2] for e in events if e[1] == "pad" and abs(e[0] - at) < 1e-6)
        self.assertEqual(chord(10.0), sorted(self.mod.TOOL_KEYS["pack"][1]))
        self.assertEqual(chord(12.0), sorted(self.mod.TOOL_KEYS["unpack"][1]))

    def test_a_tool_card_leaves_the_motif_on_the_leading_tone(self):
        events = rows(self.mod.events(FILM))
        bells = [e[2] for e in events if e[1] == "bell" and 12.0 <= e[0] < 13.0]
        self.assertEqual(bells, ["E4", "G#4"])        # unpack, in A: 5 and 7, no 1

    def test_the_closing_card_resolves_the_motif_in_d(self):
        events = rows(self.mod.events(FILM))
        bells = [e[2] for e in events if e[1] == "bell" and e[0] >= 16.0]
        self.assertEqual(bells, ["A4", "C#5", "D4", "D5"])     # D5 doubled an octave down
        landing = 16.0 + 2 * self.mod.MOTIF_STEP
        self.assertIn("D3", [e[2] for e in events if e[1] == "pad" and abs(e[0] - landing) < 1e-6])

    def test_a_new_tool_gets_a_spare_key(self):
        film = {"duration": 4.0, "cues": [{"t": 0, "kind": "part", "tool": "newtool"}]}
        pads = sorted(e[2] for e in rows(self.mod.events(film)) if e[1] == "pad")
        self.assertEqual(pads, sorted(self.mod.SPARE_KEYS[0][1]))

if __name__ == "__main__":
    unittest.main()
