#!/usr/bin/env python3
"""Generate src/data.rs for the Horizon AmbientSounds port from CreativeMD/AmbientSounds 26.x resources."""
import json, glob, os, sys

SRC = sys.argv[1] if len(sys.argv) > 1 else "/tmp/asup/up26/src/main/resources/assets/ambientsounds"
OUT = sys.argv[2] if len(sys.argv) > 2 else "data.rs"
B = SRC if os.path.basename(os.path.normpath(SRC)) == "basic" else os.path.join(SRC, "basic")


def num(x):
    if isinstance(x, bool):
        return "true" if x else "false"
    x = float(x)
    if x == int(x) and abs(x) < 1e15:
        return f"{int(x)}.0"
    return repr(x)


def rs(s):
    return json.dumps(s, ensure_ascii=False)


def slist(xs):
    if not xs:
        return "&[]"
    return "&[" + ", ".join(rs(x) for x in xs) + "]"


def opt_str(x):
    return "None" if x is None else f"Some({rs(x)})"


def opt_bool(x):
    return "None" if x is None else ("Some(true)" if x else "Some(false)")


def opt_f(x):
    return "None" if x is None else f"Some({num(x)})"


def opt_i(x):
    return "None" if x is None else f"Some({int(x)})"


def minmax(d):
    if d is None:
        return "None"
    return (f"Some(MinMax {{ min: {opt_f(d.get('min'))}, max: {opt_f(d.get('max'))}, "
            f"fade: {opt_f(d.get('fade'))} }})")


def minmax_plain(d):
    if d is None:
        return "None"
    return f"Some(MinMax {{ min: {opt_f(d.get('min'))}, max: {opt_f(d.get('max'))}, fade: None }})"


def time_spec(v):
    if v is None:
        return "None"
    if isinstance(v, str):
        names = {"day": "Day", "night": "Night", "sunrise": "Sunrise", "sunset": "Sunset",
                 "noon": "Noon", "midnight": "Midnight"}
        return f"Some(TimeSpec::{names[v]})"
    if isinstance(v, list):
        return "Some(TimeSpec::None)"
    pairs = []
    for k, val in v.items():
        if k == "type":
            continue
        pairs.append((float(k), float(val)))
    pairs.sort()
    body = ", ".join(f"({num(a)}, {num(b)})" for a, b in pairs)
    if v.get("type", "").lower() == "angle":
        return f"Some(TimeSpec::Angle(&[{body}]))"
    return f"Some(TimeSpec::Curve(&[{body}]))"


def climb(d):
    if d is None:
        return "None"
    return ("Some(Climb { min: %s, max: %s, factor: %s })" %
            (num(d.get("min", 0)), num(d.get("max", 0)), num(d.get("distance-factor", 1))))


def cond(d, indent="    "):
    g = d.get
    parts = []
    parts.append(f"always: {opt_bool(g('always'))}")
    parts.append(f"volume: {num(g('volume', 1.0))}")
    parts.append(f"day: {num(g('day', 1.0))}")
    parts.append(f"night: {num(g('night', 1.0))}")
    parts.append(f"time: {time_spec(g('time'))}")
    parts.append(f"biome_type: {opt_str(g('biome-type'))}")
    parts.append(f"biomes: {slist(g('biomes'))}")
    parts.append(f"bad_biomes: {slist(g('bad-biomes'))}")
    parts.append(f"regions: {slist(g('regions'))}")
    parts.append(f"bad_regions: {slist(g('bad-regions'))}")
    parts.append(f"raining: {opt_bool(g('raining'))}")
    parts.append(f"overall_raining: {opt_bool(g('overall-raining'))}")
    parts.append(f"snowing: {opt_bool(g('snowing'))}")
    parts.append(f"storming: {opt_bool(g('storming'))}")
    parts.append(f"underwater: {minmax(g('underwater'))}")
    parts.append(f"relative_height: {minmax(g('relative-height'))}")
    parts.append(f"absolute_height: {minmax(g('absolute-height'))}")
    parts.append(f"min_height_relative: {minmax(g('min-height-relative'))}")
    parts.append(f"max_height_relative: {minmax(g('max-height-relative'))}")
    parts.append(f"light: {minmax(g('light'))}")
    parts.append(f"block_light: {minmax(g('block-light'))}")
    parts.append(f"sky_light: {minmax(g('sky-light'))}")
    parts.append(f"air: {minmax(g('air'))}")
    parts.append(f"temperature: {minmax(g('temperature'))}")
    parts.append(f"sky: {minmax(g('sky'))}")
    parts.append(f"features: {slist(g('features'))}")
    parts.append(f"bad_features: {slist(g('bad-features'))}")
    parts.append(f"has_entity: {'true' if g('entity') is not None else 'false'}")
    variants = g("variants") or []
    if variants:
        inner = ",\n".join(indent + "    " + cond(v, indent + "    ") for v in variants)
        parts.append(f"variants: &[\n{inner}\n{indent}]")
    else:
        parts.append("variants: &[]")
    parts.append(f"transition: {opt_i(g('transition'))}")
    parts.append(f"pitch: {opt_f(g('pitch', 1.0))}")
    parts.append(f"fade_volume: {opt_f(g('fade-volume'))}")
    parts.append(f"fade_in_volume: {opt_f(g('fade-in-volume'))}")
    parts.append(f"fade_out_volume: {opt_f(g('fade-out-volume'))}")
    parts.append(f"fade_pitch: {opt_f(g('fade-pitch'))}")
    parts.append(f"fade_in_pitch: {opt_f(g('fade-in-pitch'))}")
    parts.append(f"fade_out_pitch: {opt_f(g('fade-out-pitch'))}")
    mute = g("mute")
    if mute is not None:
        mute = min(max(float(mute), 0.0), 1.0)
    parts.append(f"mute: {opt_f(mute)}")
    parts.append(f"mute_priority: {opt_f(g('mute-priority'))}")
    parts.append(f"pause: {minmax_plain(g('pause'))}")
    parts.append(f"length: {minmax_plain(g('length'))}")
    parts.append(f"underwater_pitch: {climb(g('underwater-pitch'))}")
    parts.append(f"channel: {opt_str(g('channel'))}")
    return "Cond { " + ", ".join(parts) + " }"


def sound(d, indent="    "):
    parts = [
        f"name: {rs(d.get('name', ''))}",
        f"files: {slist(d.get('files'))}",
    ]
    ch = d.get("chances")
    if ch:
        parts.append("chances: &[" + ", ".join(num(x) for x in ch) + "]")
    else:
        parts.append("chances: &[]")
    cats = d.get("category")
    if isinstance(cats, str):
        cats = [cats]
    parts.append(f"categories: {slist(cats or [])}")
    parts.append("cond: " + cond(d, indent))
    return "Sound { " + ", ".join(parts) + " }"


def region(d, dimension=None, indent="    "):
    sounds = d.get("sounds") or []
    if sounds:
        inner = ",\n".join(indent + "    " + sound(s, indent + "    ") for s in sounds)
        snd = f"&[\n{inner}\n{indent}]"
    else:
        snd = "&[]"
    parts = [
        f"name: {rs(d['name'])}",
        f"dimension: {opt_str(dimension)}",
        f"collections: {slist(d.get('sound-collections'))}",
        f"sounds: {snd}",
        "cond: " + cond(d, indent),
    ]
    return "Region { " + ", ".join(parts) + " }"


def sel(d):
    if d is None:
        return "None"
    parts = []
    parts.append(f"groups: {slist(d.get('groups'))}")
    for k in ("and", "or", "not"):
        sub = d.get(k) or []
        if sub:
            inner = ", ".join(sel(x) for x in sub)
            parts.append(f"{k}: &[{inner}]")
        else:
            parts.append(f"{k}: &[]")
    parts.append(f"low_weight: {opt_f(d.get('low-weight'))}")
    parts.append(f"high_weight: {opt_f(d.get('high-weight'))}")
    parts.append(f"low_count: {opt_f(d.get('low-count'))}")
    parts.append(f"high_count: {opt_f(d.get('high-count'))}")
    return "Sel { " + ", ".join(parts) + " }"


out = []
out.append("//! Data of AmbientSounds 6.4.1 (CreativeMD/AmbientSounds, branch 26.x), generated from its")
out.append("//! `assets/ambientsounds/basic/*.json` for this port. LGPL-3.0-only.")
out.append("")
out.append("""#[derive(Clone, Copy)]
pub struct MinMax {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub fade: Option<f64>,
}

#[derive(Clone, Copy)]
pub struct Climb {
    pub min: f64,
    pub max: f64,
    pub factor: f64,
}

#[derive(Clone, Copy)]
pub enum TimeSpec {
    Day,
    Night,
    Sunrise,
    Sunset,
    Noon,
    Midnight,
    None,
    Curve(&'static [(f64, f64)]),
    Angle(&'static [(f64, f64)]),
}""")
out.append("""
#[derive(Clone, Copy)]
pub struct Cond {
    pub always: Option<bool>,
    pub volume: f64,
    pub day: f64,
    pub night: f64,
    pub time: Option<TimeSpec>,
    pub biome_type: Option<&'static str>,
    pub biomes: &'static [&'static str],
    pub bad_biomes: &'static [&'static str],
    pub regions: &'static [&'static str],
    pub bad_regions: &'static [&'static str],
    pub raining: Option<bool>,
    pub overall_raining: Option<bool>,
    pub snowing: Option<bool>,
    pub storming: Option<bool>,
    pub underwater: Option<MinMax>,
    pub relative_height: Option<MinMax>,
    pub absolute_height: Option<MinMax>,
    pub min_height_relative: Option<MinMax>,
    pub max_height_relative: Option<MinMax>,
    pub light: Option<MinMax>,
    pub block_light: Option<MinMax>,
    pub sky_light: Option<MinMax>,
    pub air: Option<MinMax>,
    pub temperature: Option<MinMax>,
    pub sky: Option<MinMax>,
    pub features: &'static [&'static str],
    pub bad_features: &'static [&'static str],
    pub variants: &'static [Cond],
    pub has_entity: bool,
    pub transition: Option<i32>,
    pub pitch: Option<f64>,
    pub fade_volume: Option<f64>,
    pub fade_in_volume: Option<f64>,
    pub fade_out_volume: Option<f64>,
    pub fade_pitch: Option<f64>,
    pub fade_in_pitch: Option<f64>,
    pub fade_out_pitch: Option<f64>,
    pub mute: Option<f64>,
    pub mute_priority: Option<f64>,
    pub pause: Option<MinMax>,
    pub length: Option<MinMax>,
    pub underwater_pitch: Option<Climb>,
    pub channel: Option<&'static str>,
}

pub struct Sound {
    pub name: &'static str,
    pub files: &'static [&'static str],
    pub chances: &'static [f64],
    pub categories: &'static [&'static str],
    pub cond: Cond,
}

pub struct Region {
    pub name: &'static str,
    pub dimension: Option<&'static str>,
    pub collections: &'static [&'static str],
    pub sounds: &'static [Sound],
    pub cond: Cond,
}

pub struct Dimension {
    pub name: &'static str,
    pub names: &'static [&'static str],
    pub bad_names: &'static [&'static str],
    pub mute: bool,
    pub night: Option<bool>,
    pub rain: Option<bool>,
    pub storm: Option<bool>,
    pub biome_selector: Option<Cond>,
    pub surface_selector: Option<Cond>,
    pub underground_selector: Option<Cond>,
    pub average_height: Option<i32>,
    pub regions: &'static [Region],
}

pub struct Category {
    pub name: &'static str,
    pub parent: Option<&'static str>,
    pub cond: Cond,
}

pub struct Collection {
    pub name: &'static str,
    pub sounds: &'static [Sound],
}

#[derive(Clone, Copy)]
pub enum BlockEntry {
    Exact(&'static str),
    Tag(&'static str),
    Group(&'static str),
}

pub struct BlockGroup {
    pub name: &'static str,
    pub entries: &'static [BlockEntry],
}

pub struct Feature {
    pub name: &'static str,
    pub sel: Sel,
}

pub struct Sel {
    pub groups: &'static [&'static str],
    pub and: &'static [Sel],
    pub or: &'static [Sel],
    pub not: &'static [Sel],
    pub low_weight: Option<f64>,
    pub high_weight: Option<f64>,
    pub low_count: Option<f64>,
    pub high_count: Option<f64>,
}

pub struct EngineCfg {
    pub environment_tick_time: i32,
    pub sound_tick_time: i32,
    pub block_scan_distance: i32,
    pub average_height_scan_distance: i32,
    pub average_height_scan_count: i32,
    pub biome_scan_distance: i32,
    pub biome_scan_count: i32,
    pub air_pocket_count: usize,
    pub air_pocket_groups: &'static [(i32, f64)],
    pub air_distance: i32,
    pub air_sky_distance: i32,
    pub air_sky_weight: f64,
    pub air_min: f64,
    pub air_max: f64,
    pub sky_distance: i32,
    pub sky_min_count: f64,
    pub sky_max_count: f64,
    pub biome_types: &'static [&'static str],
    pub default_biome_type: &'static str,
    pub fade_volume: f64,
    pub fade_pitch: f64,
}""")

eng = json.load(open(os.path.join(B, "engine.json")))
aps = eng["air-pocket-groups"]
out.append("""
pub const ENGINE_CFG: EngineCfg = EngineCfg {
    environment_tick_time: %d,
    sound_tick_time: %d,
    block_scan_distance: %d,
    average_height_scan_distance: %d,
    average_height_scan_count: %d,
    biome_scan_distance: %d,
    biome_scan_count: %d,
    air_pocket_count: %d,
    air_pocket_groups: &[%s],
    air_distance: %d,
    air_sky_distance: %d,
    air_sky_weight: %s,
    air_min: %s,
    air_max: %s,
    sky_distance: %d,
    sky_min_count: %s,
    sky_max_count: %s,
    biome_types: %s,
    default_biome_type: %s,
    fade_volume: %s,
    fade_pitch: %s,
};
""" % (eng["environment-tick-time"], eng["sound-tick-time"], eng["block-scan-distance"],
       eng["average-height-scan-distance"], eng["average-height-scan-count"],
       eng["biome-scan-distance"], eng["biome-scan-count"], eng["air-pocket-count"],
       ", ".join("(%d, %s)" % (g["distance"], num(g["weight"])) for g in aps),
       eng["air-distance"], eng["air-sky-distance"], num(eng["air-sky-weight"]),
       num(eng["air-min"]), num(eng["air-max"]), eng["sky-distance"],
       num(eng["sky-min-count"]), num(eng["sky-max-count"]), slist(eng["biome-types"]),
       rs(eng["default-biome-type"]), num(eng["fade-volume"]), num(eng["fade-pitch"])))

feats = []
for f in sorted(glob.glob(os.path.join(B, "features", "*.json"))):
    d = json.load(open(f))
    feats.append("    Feature { name: %s, sel: %s }," % (rs(d["name"]), sel(d)))
out.append("pub static FEATURES: &[Feature] = &[\n" + "\n".join(feats) + "\n];\n")

bgs = []
for f in sorted(glob.glob(os.path.join(B, "blockgroups", "*.json"))):
    name = os.path.basename(f)[:-5]
    entries = []
    for e in json.load(open(f)):
        e = e.split("[")[0]
        if e.startswith("#"):
            entries.append("BlockEntry::Tag(%s)" % rs(e[1:]))
        elif e.startswith("&"):
            entries.append("BlockEntry::Group(%s)" % rs(e[1:]))
        else:
            entries.append("BlockEntry::Exact(%s)" % rs(e))
    bgs.append("    BlockGroup { name: %s, entries: &[%s] }," % (rs(name), ", ".join(entries)))
out.append("pub static BLOCK_GROUPS: &[BlockGroup] = &[\n" + "\n".join(bgs) + "\n];\n")

cats = []
for f in sorted(glob.glob(os.path.join(B, "sound_categories", "*.json"))):
    name = os.path.basename(f)[:-5]
    d = json.load(open(f))
    cats.append("    Category { name: %s, parent: %s, cond: %s }," % (rs(name), opt_str(d.get("parent")), cond(d)))
out.append("pub static CATEGORIES: &[Category] = &[\n" + "\n".join(cats) + "\n];\n")

cols = []
for f in sorted(glob.glob(os.path.join(B, "sound_collections", "*.json"))):
    name = os.path.basename(f)[:-5]
    d = json.load(open(f))
    sounds = d.get("sounds") or []
    inner = ",\n".join("        " + sound(s, "        ") for s in sounds)
    cols.append("    Collection { name: %s, sounds: &[\n%s\n    ] }," % (rs(name), inner))
out.append("pub static COLLECTIONS: &[Collection] = &[\n" + "\n".join(cols) + "\n];\n")

regs = []
for f in sorted(glob.glob(os.path.join(B, "regions", "*.json"))):
    d = json.load(open(f))
    regs.append("    " + region(d))
out.append("pub static REGIONS: &[Region] = &[\n" + ",\n".join(regs) + ",\n];\n")

dims = []
for f in sorted(glob.glob(os.path.join(B, "dimensions", "*.json"))):
    name = os.path.basename(f)[:-5]
    d = json.load(open(f))
    drs = d.get("regions") or []
    if drs:
        inner = ",\n".join("            " + region(r, name, "            ") for r in drs)
        dregs = "&[\n" + inner + "\n        ]"
    else:
        dregs = "&[]"
    bs = d.get("biome-selector")
    ss = d.get("surface-selector")
    us = d.get("underground-selector")
    dims.append("    Dimension { name: %s, names: %s, bad_names: %s, mute: %s, night: %s, rain: %s, storm: %s, biome_selector: %s, surface_selector: %s, underground_selector: %s, average_height: %s, regions: %s }"
                % (rs(name), slist(d.get("dimension-names")), slist(d.get("bad-dimension-names")),
                   "true" if d.get("mute") else "false", opt_bool(d.get("night")),
                   opt_bool(d.get("rain")), opt_bool(d.get("storm")),
                   ("Some(" + cond(bs) + ")") if bs is not None else "None",
                   ("Some(" + cond(ss) + ")") if ss is not None else "None",
                   ("Some(" + cond(us) + ")") if us is not None else "None",
                   opt_i(d.get("average-height")), dregs))
out.append("pub static DIMENSIONS: &[Dimension] = &[\n" + ",\n".join(dims) + ",\n];\n")

open(OUT, "w", encoding="utf-8").write("\n".join(out) + "\n")
print("wrote", OUT, os.path.getsize(OUT), "bytes")
