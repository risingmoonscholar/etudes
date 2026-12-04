#!/usr/bin/env python3
"""Write the HTML page a release film is rendered from.

    scripts/release-film.py RELEASE OUT_DIR

RELEASE is a changelog entry such as etudes-0.6.0. The page shows:

  1. the slate from site/brand.json ("{tool} {version}", then the byline);
  2. the entry's headline;
  3. the entry's own runs, typed command by command, with the output lines
     the entry shows, and one caption per run from the entry's film.captions;
  4. each part of the release (each entry whose "release" names this one):
     the brand's transition slate, its headline, and its runs, before and
     after side by side, or one panel for a tool's first release;
  5. a closing card.

Every command, output line and exit code comes from the entries, which
scripts/check-site.py holds to their raw logs, so the film cannot show output
the tools did not print. Only the captions are written by hand.

The page has no clock of its own. window.filmDuration is its length in
seconds and window.seek(t) draws the frame at time t, so the renderer
(scripts/render-release-film.swift) decides every frame. OUT_DIR gets
film.html and the three fonts.
"""
import html
import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "site"


def load(slug):
    path = SITE / "changelog" / f"{slug}.json"
    if not path.is_file():
        raise SystemExit(f"FAIL site/changelog/{slug}.json does not exist")
    return json.loads(path.read_text(encoding="utf-8"))


def plain(parts):
    return "".join(p.get("code", p.get("text", "")) for p in parts)


def notes(run):
    """A run's JSON fields as the comment lines the site shows (build-site.py
    json_field), so a field never reads as something the tool printed."""
    label = "--json" if "--json" in run["command"].split() else "JSON reply"
    return [f'# {label} has no {f["path"]} key' if not f["present"]
            else f'# {label} {f["path"]}: {json.dumps(f["value"])}'
            for f in run.get("fields", [])]


def side(entry, name):
    data = entry[name]
    return {"build": data["build"],
            "runs": [{"command": r["command"], "output": r["output"], "notes": notes(r), "exit": r["exit"]}
                     for r in data["runs"]]}


def main(argv):
    if len(argv) != 3:
        print(__doc__.strip().splitlines()[2].strip(), file=sys.stderr)
        return 2
    slug, out = argv[1], Path(argv[2])
    entry = load(slug)
    if entry.get("release"):
        raise SystemExit(f"FAIL {slug} is part of {entry['release']}; film the release itself")
    captions = (entry.get("film") or {}).get("captions")
    runs = entry["after"]["runs"] + [entry["next"]]
    if not captions or len(captions) != len(runs):
        raise SystemExit(f"FAIL site/changelog/{slug}.json: film.captions needs one caption for each "
                         f"of its {len(runs)} runs, the last being next")
    parts = []
    for path in sorted((SITE / "changelog").glob("*.json")):
        other = json.loads(path.read_text(encoding="utf-8"))
        if other.get("release") == slug:
            parts.append(other)
    parts.sort(key=lambda e: e["tool"])
    brand = json.loads((SITE / "brand.json").read_text(encoding="utf-8"))

    # The poster is the terminal just after the run whose command the entry
    # names in film.poster has shown all its lines, caption still on screen.
    poster = (entry.get("film") or {}).get("poster")
    picked = [i for i, r in enumerate(runs) if r["command"] == poster]
    if len(picked) != 1:
        raise SystemExit(f"FAIL site/changelog/{slug}.json: film.poster must be the command of "
                         f"exactly one of its runs, not {poster!r}")

    data = {
        "tool": entry["tool"], "version": entry["version"],
        "poster": picked[0],
        "headline": entry["headline"],
        "slate": [line.format(tool=entry["tool"], version=entry["version"]) for line in brand["slate"]["intro"]],
        "runs": [{"command": r["command"], "output": r["output"], "notes": notes(r), "exit": r["exit"],
                  "caption": c}
                 for r, c in zip(runs, captions)],
        "parts": [],
    }
    for part in parts:
        item = {"tool": part["tool"], "version": part["version"], "label": part["label"],
                "headline": part["headline"], "after": side(part, "after")}
        if part.get("intro"):
            item["slate"] = [f"{part['tool']} {part['version']}", part["label"]]
        else:
            old = part["before"]["build"].split()[-1]
            transition = brand["slate"]["transition"]
            # The second line is a claim: the release runs show it is true when
            # both sides ran the same commands, which the entry records.
            same = [r["command"] for r in part["before"]["runs"]] == [r["command"] for r in part["after"]["runs"]]
            item["slate"] = [transition[0].format(tool=part["tool"], old=old, new=part["version"])]
            if same:
                item["slate"].append(transition[1])
            item["before"] = side(part, "before")
        data["parts"].append(item)

    light = brand["themes"]["light"]
    meaning = brand["meaning"]
    home = brand["home"]["light"]
    out.mkdir(parents=True, exist_ok=True)
    for font in ("Geist-Variable.ttf", "GeistMono-Variable.ttf", "GeistSerif-Regular.ttf"):
        shutil.copy2(SITE / "assets/fonts" / font, out / font)
    page = TEMPLATE.replace("/*DATA*/", json.dumps(data, ensure_ascii=False))
    for key, value in {**{f"--{k}": v for k, v in light.items()},
                       "--before": home["before"], "--after": home["after"],
                       "--held": meaning["held"]}.items():
        page = page.replace(f"{key}: #000;", f"{key}: {value};", 1)
    (out / "film.html").write_text(page, encoding="utf-8")
    print(f"ok   wrote {out / 'film.html'}: {len(data['runs'])} runs and {len(parts)} parts of {slug}")
    return 0


TEMPLATE = r"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<style>
@font-face { font-family: "Geist"; src: url("Geist-Variable.ttf"); font-weight: 100 900; }
@font-face { font-family: "Geist Mono"; src: url("GeistMono-Variable.ttf"); font-weight: 100 900; }
@font-face { font-family: "Geist Serif"; src: url("GeistSerif-Regular.ttf"); }
:root {
  --bg: #000; --fg: #000; --muted: #000; --border: #000; --border-strong: #000;
  --code-bg: #000; --hover-bg: #000; --link: #000; --code-fg: #000; --code-tint: #000;
  --code-border: #000; --before: #000; --after: #000; --held: #000;
}
html, body { margin: 0; width: 1600px; height: 900px; overflow: hidden; background: var(--bg); color: var(--fg);
  font-family: "Geist", sans-serif; -webkit-font-smoothing: antialiased; }
.scene { position: absolute; inset: 0; opacity: 0; display: flex; flex-direction: column;
  justify-content: center; align-items: center; }
.slate .big { font-family: "Geist Serif", serif; font-size: 112px; line-height: 1.05; letter-spacing: -0.02em; }
/* The byline under the opening title sits flush with its right edge, like the
   composer's credit on a score; a tool's card centers its line. The closing
   card keeps its own left-aligned block. */
.slate { text-align: right; }
.slate.part { text-align: center; }
.slate .small { font-size: 30px; color: var(--muted); margin-top: 28px; }
.headline { font-family: "Geist Serif", serif; font-size: 72px; line-height: 1.12; letter-spacing: -0.015em;
  text-align: center; max-width: 1300px; }
.tools { display: flex; gap: 40px; margin-top: 56px; font-family: "Geist Mono", monospace; font-size: 34px; }
.tools span { color: var(--code-fg); }
.term { font-family: "Geist Mono", monospace; font-size: 15.5px; line-height: 23px; white-space: pre-wrap;
  word-break: break-all; }
.window { width: 1440px; border: 1px solid var(--border-strong); border-radius: 18px; background: var(--bg);
  overflow: hidden; }
.bar { height: 46px; border-bottom: 1px solid var(--border); display: flex; align-items: center; padding: 0 20px;
  gap: 10px; color: var(--muted); font-size: 17px; }
.bar i { width: 13px; height: 13px; border-radius: 50%; background: var(--border-strong); display: inline-block; }
.bar b { font-weight: 500; margin-left: 12px; }
.screen { margin: 22px 28px 22px 12px; padding-left: 16px; height: 621px; overflow: hidden; }
.cmd { color: var(--code-fg); }
.prompt { color: var(--muted); }
.exit { color: var(--muted); }
.note { color: var(--muted); font-style: italic; }
.cursor { display: inline-block; width: 9px; height: 19px; background: var(--fg); vertical-align: -3px; }
.line.held { box-shadow: inset 5px 0 0 var(--held); padding-left: 12px; margin-left: -12px; }
.caption { position: absolute; left: 0; right: 0; bottom: 34px; text-align: center; font-size: 30px; font-weight: 500; }
.parthead { width: 1440px; margin-bottom: 22px; }
.parthead .meta { font-family: "Geist Mono", monospace; font-size: 20px; color: var(--muted); margin-bottom: 8px; }
.parthead .title { font-family: "Geist Serif", serif; font-size: 46px; line-height: 1.12; letter-spacing: -0.01em; }
.compare { width: 1440px; display: grid; gap: 20px; }
.compare.two { grid-template-columns: 1fr 1fr; }
.panel { border: 1px solid var(--border-strong); border-radius: 14px; overflow: hidden; }
.panel .head { display: flex; justify-content: space-between; align-items: center; padding: 12px 18px;
  border-bottom: 1px solid var(--border); font-weight: 600; font-size: 19px; }
.panel .head span:last-child { font-family: "Geist Mono", monospace; font-weight: 400; font-size: 16px; color: var(--muted); }
.panel .head .dot { width: 13px; height: 13px; border-radius: 50%; display: inline-block; margin-right: 10px; vertical-align: -1px; }
.panel .body { padding: 18px 20px; min-height: 150px; font-size: 16px; line-height: 25px;
  word-break: normal; overflow-wrap: anywhere; }
.end .big { font-family: "Geist Serif", serif; font-size: 92px; letter-spacing: -0.02em; }
.end .small { font-size: 28px; color: var(--muted); margin-top: 22px; }
.end .url { font-family: "Geist Mono", monospace; font-size: 26px; color: var(--code-fg); margin-top: 40px; }
</style></head>
<body><div id="stage"></div>
<script>
const D = /*DATA*/;
const esc = s => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const clamp = (x, a, b) => Math.max(a, Math.min(b, x));
const ease = x => { x = clamp(x, 0, 1); return x * x * (3 - 2 * x); };
// Opacity for a scene that runs from a to b: in over 0.45 s, out over 0.35 s.
const fade = (t, a, b) => Math.min(ease((t - a) / 0.45), ease((b - t) / 0.35));
const TYPE = 34;          // characters a second when a command is typed
const LINE = 0.07;        // seconds between output lines
const stage = document.getElementById("stage");
const scenes = [];
let at = 0;
// What happens when, for the sound track: scene starts, each typed key, each
// output line, each finished run. Built from the same times the frames are
// drawn from, so sound and picture cannot drift apart.
const cues = [];
function cue(t, kind, more) { cues.push(Object.assign({ t: Math.round(t * 1e4) / 1e4, kind }, more || {})); }
function runCues(base, runs, times, more) {
  runs.forEach((r, i) => {
    const k = times[i];
    for (let j = 0; j < r.command.length; j++) cue(base + k.start + j / TYPE, "key", more);
    const first = base + k.typed + 0.3;
    r.output.forEach((l, j) => cue(first + j * LINE, "line", Object.assign({ held: / stash .* completed /.test(l) }, more)));
    r.notes.forEach((l, j) => cue(first + (r.output.length + j) * LINE, "line", more));
    cue(first + Math.max(r.output.length - 1, 0) * LINE, "done",
        Object.assign({ exit: r.exit, undo: /^etudes undo\b/.test(r.command) }, more));
  });
}

function scene(length, html, draw) {
  const el = document.createElement("div");
  el.className = "scene";
  el.innerHTML = html;
  stage.appendChild(el);
  scenes.push({ el, a: at, b: at + length, draw });
  at += length;
  return el;
}

// 1. The slate.
cue(at, "slate");
scene(2.8, `<div class="slate"><div class="big">${esc(D.slate[0])}</div>` +
  D.slate.slice(1).map(l => `<div class="small">${esc(l)}</div>`).join("") + `</div>`);

// 2. The headline, and the tools that are now one binary.
const parts = D.parts.map(p => p.tool);
cue(at, "headline");
parts.forEach((n, i) => cue(at + 0.9 + i * 0.28, "tool"));
scene(4.0, `<div class="headline">${esc(D.headline)}</div><div class="tools">` +
  parts.map(n => `<span>${esc(n)}</span>`).join("") + `</div>`,
  (el, t) => el.querySelectorAll(".tools span").forEach((s, i) => s.style.opacity = ease((t - 0.9 - i * 0.28) / 0.35)));

// 3. The release's own runs, in one terminal.
function steps(runs) {
  // Times, from the start of the terminal scene, at which each run starts
  // typing, finishes typing, and has shown all its lines; and where it ends.
  let s = 0.5; const out = [];
  for (const r of runs) {
    const typed = s + r.command.length / TYPE;
    const shown = typed + 0.3 + (r.output.length + r.notes.length) * LINE;
    const hold = /history/.test(r.command) ? 2.6 : 1.7;
    out.push({ start: s, typed, shown, end: shown + hold });
    s = shown + hold;
  }
  return out;
}
function terminal(runs, times, t, last) {
  let html = "";
  runs.forEach((r, i) => {
    const k = times[i];
    if (t < k.start) return;
    const n = Math.floor(clamp((t - k.start) * TYPE, 0, r.command.length));
    const typing = t < k.typed + 0.3;
    html += `<div class="line"><span class="prompt">$ </span><span class="cmd">${esc(r.command.slice(0, n))}</span>` +
      (typing && (i === last || last === undefined) ? `<span class="cursor"></span>` : "") + `</div>`;
    if (typing) return;
    const lines = Math.floor(clamp((t - k.typed - 0.3) / LINE + 1, 0, r.output.length));
    r.output.slice(0, lines).forEach(l => {
      const held = last !== undefined && i === runs.length - 1 && / stash .* completed /.test(l);
      html += `<div class="line${held ? " held" : ""}">${esc(l)}</div>`;
    });
    if (lines === r.output.length) {
      r.notes.forEach(l => { html += `<div class="line note">${esc(l)}</div>`; });
      html += `<div class="line exit">exit ${r.exit}</div>`;
    }
    html += `<div class="line">&nbsp;</div>`;
  });
  return html;
}
const times = steps(D.runs);
const termLength = times[times.length - 1].end + 0.4;
// Half a second after the poster run has shown its lines, before its caption fades.
window.filmPoster = at + times[D.poster].shown + 0.5;
cue(at, "terminal");
runCues(at, D.runs, times);
scene(termLength, `<div class="window"><div class="bar"><i></i><i></i><i></i><b>${esc(D.tool)} ${esc(D.version)}</b></div>` +
  `<div class="screen term"></div></div><div class="caption"></div>`,
  (el, t) => {
    const screen = el.querySelector(".screen");
    screen.innerHTML = terminal(D.runs, times, t, D.runs.length - 1);
    // Scroll by whole lines, so the top line is never cut in half.
    const over = screen.scrollHeight - screen.clientHeight;
    screen.scrollTop = over > 0 ? Math.ceil(over / 23) * 23 : 0;
    const i = times.findIndex(k => t >= k.start && t < k.end);
    const cap = el.querySelector(".caption");
    cap.textContent = i < 0 ? "" : D.runs[i].caption;
    cap.style.opacity = i < 0 ? 0 : Math.min(ease((t - times[i].start) / 0.3), ease((times[i].end - t) / 0.3));
  });

// 4. Each part: its slate, then its headline and runs.
function panel(name, build, color) {
  return `<div class="panel"><div class="head"><span>${color ? `<span class="dot" style="background:${color}"></span>` : ""}` +
    `${esc(name)}</span><span>${esc(build)}</span></div><div class="body term"></div></div>`;
}
for (const p of D.parts) {
  cue(at, "part", { tool: p.tool });
  scene(2.0, `<div class="slate part"><div class="big" style="font-size:88px">${esc(p.slate[0])}</div>` +
    p.slate.slice(1).map(l => `<div class="small">${esc(l)}</div>`).join("") + `</div>`);
  const sides = p.before ? [["Before", p.before, "var(--before)"], ["After", p.after, "var(--after)"]]
                         : [["First release", p.after, "var(--after)"]];
  const sideTimes = sides.map(([, s]) => steps(s.runs));
  const length = Math.max(...sideTimes.map(ts => ts[ts.length - 1].shown)) + 2.4;
  sides.forEach(([n, s], i) => runCues(at, s.runs, sideTimes[i], { side: n === "Before" ? "before" : "after" }));
  scene(length,
    `<div class="parthead"><div class="meta">${esc(p.tool)} ${esc(p.version)} · ${esc(p.label)}</div>` +
    `<div class="title">${esc(p.headline)}</div></div>` +
    `<div class="compare${sides.length > 1 ? " two" : ""}">` + sides.map(([n, s, c]) => panel(n, s.build, c)).join("") + `</div>`,
    (el, t) => el.querySelectorAll(".panel .body").forEach((b, i) => {
      b.innerHTML = terminal(sides[i][1].runs, sideTimes[i], t);
    }));
}

// 5. The closing card.
cue(at, "end");
scene(3.4, `<div class="end"><div class="big">${esc(D.tool)} ${esc(D.version)}</div>` +
  `<div class="small">${esc(D.parts.map(p => p.tool).concat([D.tool]).join(" · "))}</div>` +
  `<div class="url">github.com/risingmoonscholar/etudes</div></div>`);

window.filmDuration = at;
window.filmCues = cues.sort((x, y) => x.t - y.t);
window.seek = t => {
  for (const s of scenes) {
    const on = t >= s.a - 0.01 && t <= s.b + 0.01;
    s.el.style.display = on ? "flex" : "none";
    if (!on) continue;
    s.el.style.opacity = fade(t, s.a, s.b);
    if (s.draw) s.draw(s.el, t - s.a);
  }
  return t;
};
window.seek(0);
</script></body></html>
"""

if __name__ == "__main__":
    sys.exit(main(sys.argv))
