//! AmbientSounds for Horizon PE: a port of AmbientSounds 6.4.1 (CreativeMD/AmbientSounds,
//! LGPL-3.0-only) to Horizon's mod API. LGPL-3.0-only.
//!
//! The port follows the original mod's data (`assets/ambientsounds/basic/*.json`, generated into
//! [`data`]) and its engine: a slow scan of the terrain, the air pocket, the biomes and the
//! weather drives the mod's region conditions, and each region plays its ambient beds and
//! individual sounds with the original volumes, fades, pitches, pause and length ranges.
//!
//! What differs from the Java mod is recorded in the port's README (no config GUI; the air
//! pocket scan and the feature block groups are approximated; the entity condition is not read).

mod data;

use data::*;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use mod_api::{
    ClientHost, ClientLevelLoadEvent, Heightmap, Hooks, Host, LevelRef, LightLayer,
    MusicLayersEvent, Registrar, RegistrationContext, SettingSpec, SoundPlay, SoundRef,
    SoundSource, SoundState,
};

const MOD_ID: &str = "ambientsounds";
/// The largest air pocket scan: 12,000 blocks (the original scans up to 50,000 on its own thread).
const SCAN_CAP: usize = 12_000;
const FACE_CAP: usize = 4_000;

static ENGINE: Mutex<Engine> = Mutex::new(Engine::new());
static LOADED: AtomicBool = AtomicBool::new(false);
static ENABLED: AtomicBool = AtomicBool::new(true);
static VOLUME: Mutex<f64> = Mutex::new(1.0);

// ---------------------------------------------------------------------------
// Data helpers
// ---------------------------------------------------------------------------

impl MinMax {
    fn is(&self, v: f64) -> bool {
        self.min.is_none_or(|m| v >= m) && self.max.is_none_or(|m| v <= m)
    }
    fn volume(&self, v: f64) -> f64 {
        if !self.is(v) {
            return 0.0;
        }
        let Some(fade) = self.fade else {
            return 1.0;
        };
        if fade <= 0.0 {
            return 1.0;
        }
        let mut vol = 1.0f64;
        if let Some(min) = self.min {
            vol = ((v - min).abs() / fade).clamp(0.0, 1.0);
        }
        if let Some(max) = self.max {
            vol = vol.min(((v - max).abs() / fade).clamp(0.0, 1.0));
        }
        vol
    }
    fn volume_special(&self, min: f64, v: f64, max: f64) -> f64 {
        if self.fade.is_none() {
            return if self.is(v) { 1.0 } else { 0.0 };
        }
        let vol = self.volume(v);
        if vol >= 1.0 {
            return 1.0;
        }
        self.volume(min).max(self.volume(max))
    }
    fn random(&self) -> f64 {
        match (self.min, self.max) {
            (None, None) => 0.0,
            (Some(a), None) => a,
            (None, Some(b)) => rand01() * b,
            (Some(a), Some(b)) => a + rand01() * (b - a),
        }
    }
}

impl Cond {
    fn max_height(&self, v: f64) -> Option<f64> {
        let _ = v;
        None
    }
}

fn curve(points: &[(f64, f64)], v: f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let first = points[0];
    let last = points[points.len() - 1];
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(points.len() + 2);
    pts.push((last.0 - (last.0 - first.0).max(0.0) - 24.0, last.1));
    pts.extend_from_slice(points);
    pts.push((first.0 + 24.0, first.1));
    // Find the segment around v, as the original interpolation does (points ascending).
    for i in 0..pts.len().saturating_sub(1) {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[i + 1];
        if v >= x0 && v <= x1 && x1 > x0 {
            return y0 + (y1 - y0) * ((v - x0) / (x1 - x0));
        }
    }
    // Wrapping or duplicate x: use the nearest point.
    let mut best = points[0];
    let mut best_d = f64::MAX;
    for &(x, y) in &pts {
        let d = (v - x).abs();
        if d < best_d {
            best_d = d;
            best = (x, y);
        }
    }
    let _ = best;
    // nearest point's value
    let mut value = points[0].1;
    let mut bd = f64::MAX;
    for &(x, y) in &pts {
        let d = (v - x).abs();
        if d < bd {
            bd = d;
            value = y;
        }
    }
    value
}

fn time_value(ts: TimeSpec, env: &Env) -> f64 {
    match ts {
        TimeSpec::Day => curve(&[(6.0, 0.0), (7.0, 1.0), (17.0, 1.0), (18.0, 0.0)], env.hour),
        TimeSpec::Night => curve(
            &[
                (0.0, 1.0),
                (4.0, 1.0),
                (5.0, 0.0),
                (19.0, 0.0),
                (19.0001, 1.0),
                (24.0, 1.0),
            ],
            env.hour,
        ),
        TimeSpec::Sunrise => curve(&[(5.0, 0.0), (6.0, 1.0), (6.0001, 0.0)], env.hour),
        TimeSpec::Sunset => curve(&[(18.0, 0.0), (19.0, 1.0), (19.0001, 0.0)], env.hour),
        TimeSpec::Noon => curve(
            &[(10.5, 0.0), (11.0, 1.0), (13.0, 1.0), (13.5, 0.0)],
            env.hour,
        ),
        TimeSpec::Midnight => curve(
            &[
                (0.0, 1.0),
                (1.0, 1.0),
                (1.5, 0.0),
                (22.5, 0.0),
                (22.5001, 1.0),
                (24.0, 1.0),
            ],
            env.hour,
        ),
        TimeSpec::None => 0.0,
        TimeSpec::Curve(points) => curve(points, env.hour),
        TimeSpec::Angle(points) => curve(points, env.hour * 15.0),
    }
}

fn wildcard(text: &str, pattern: &str) -> bool {
    if !pattern.contains('*') {
        return text.contains(pattern);
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut rest = text;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        match rest.find(part) {
            Some(at) if i == 0 || at >= 0 => rest = &rest[at + part.len()..],
            _ => return false,
        }
    }
    if let Some(last) = parts.last() {
        if !last.is_empty() && !pattern.ends_with('*') && !text.ends_with(last) {
            return false;
        }
    }
    true
}

fn dimension_matches(dim: &Dimension, name: &str) -> bool {
    let lower = name.to_lowercase();
    for bad in dim.bad_names {
        if wildcard(&lower, &bad.to_lowercase()) {
            return false;
        }
    }
    if dim.names.is_empty() {
        return true;
    }
    dim.names.iter().any(|n| wildcard(&lower, &n.to_lowercase()))
}

fn biome_matches(biome: &str, pattern: &str, host: &dyn ClientHost, level: LevelRef) -> bool {
    if let Some(tag) = pattern.strip_prefix('#') {
        let full = if tag.contains(':') {
            tag.to_owned()
        } else {
            format!("minecraft:{tag}")
        };
        level.biome_in_tag(host, biome, &full).unwrap_or(false)
    } else if pattern.contains(':') {
        wildcard(biome, pattern)
    } else {
        // The original wraps the pattern, so `forest` matches `minecraft:forest` too; keep the
        // namespace out when a bare pattern has no colon.
        let short = biome.split_once(':').map(|(_, b)| b).unwrap_or(biome);
        wildcard(short, pattern) || wildcard(biome, pattern)
    }
}

// ---------------------------------------------------------------------------
// Selection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Props {
    transition: Option<i32>,
    pitch: Option<f64>,
    fade_volume: Option<f64>,
    fade_in_volume: Option<f64>,
    fade_out_volume: Option<f64>,
    fade_pitch: Option<f64>,
    fade_in_pitch: Option<f64>,
    fade_out_pitch: Option<f64>,
    mute: Option<f64>,
    mute_priority: Option<f64>,
    pause: Option<MinMax>,
    length: Option<MinMax>,
    underwater_pitch: Option<Climb>,
}

fn props_of(c: &Cond) -> Props {
    Props {
        transition: c.transition,
        pitch: c.pitch,
        fade_volume: c.fade_volume,
        fade_in_volume: c.fade_in_volume,
        fade_out_volume: c.fade_out_volume,
        fade_pitch: c.fade_pitch,
        fade_in_pitch: c.fade_in_pitch,
        fade_out_pitch: c.fade_out_pitch,
        mute: c.mute,
        mute_priority: c.mute_priority,
        pause: c.pause,
        length: c.length,
        underwater_pitch: c.underwater_pitch,
    }
}

fn overlay(base: Props, over: Props) -> Props {
    Props {
        transition: over.transition.or(base.transition),
        pitch: over.pitch.or(base.pitch),
        fade_volume: over.fade_volume.or(base.fade_volume),
        fade_in_volume: over.fade_in_volume.or(base.fade_in_volume),
        fade_out_volume: over.fade_out_volume.or(base.fade_out_volume),
        fade_pitch: over.fade_pitch.or(base.fade_pitch),
        fade_in_pitch: over.fade_in_pitch.or(base.fade_in_pitch),
        fade_out_pitch: over.fade_out_pitch.or(base.fade_out_pitch),
        mute: over.mute.or(base.mute),
        mute_priority: over.mute_priority.or(base.mute_priority),
        pause: over.pause.or(base.pause),
        length: over.length.or(base.length),
        underwater_pitch: over.underwater_pitch.or(base.underwater_pitch),
    }
}

#[derive(Clone, Copy)]
struct Pick {
    cv: f64,
    sv: f64,
    props: Props,
}

impl Pick {
    fn volume(&self) -> f64 {
        self.cv * self.sv
    }
    fn mul_volume(&mut self, other: &Pick) {
        self.cv *= other.cv;
        self.sv *= other.sv;
    }
}

#[derive(Clone)]
struct Env {
    dimension: usize,
    silent: bool,
    muted: bool,
    night: bool,
    hour: f64,
    raining: bool,
    snowing: bool,
    thundering: bool,
    rain_surface_volume: f64,
    /// biome id, condition volume, setting volume
    biome_areas: Vec<(String, f64, f64)>,
    /// biome type, condition volume, setting volume
    biome_type_volumes: Vec<(&'static str, f64, f64)>,
    abs_height: f64,
    rel_height: f64,
    rel_min_height: f64,
    rel_max_height: f64,
    underwater: f64,
    temperature: f64,
    avg_light: f64,
    avg_block_light: f64,
    avg_sky_light: f64,
    air: f64,
    sky: f64,
    features: Vec<(&'static str, f64)>,
}

impl Env {
    const fn new() -> Self {
        Self {
            dimension: usize::MAX,
            silent: true,
            muted: false,
            night: false,
            hour: 12.0,
            raining: false,
            snowing: false,
            thundering: false,
            rain_surface_volume: 0.0,
            biome_areas: Vec::new(),
            biome_type_volumes: Vec::new(),
            abs_height: 64.0,
            rel_height: 4.0,
            rel_min_height: 4.0,
            rel_max_height: 4.0,
            underwater: 0.0,
            temperature: 0.8,
            avg_light: 15.0,
            avg_block_light: 0.0,
            avg_sky_light: 15.0,
            air: 1.0,
            sky: 1.0,
            features: Vec::new(),
        }
    }
    fn is_rain_audible_at_surface(&self) -> bool {
        self.rain_surface_volume > 0.0
    }
    fn feature(&self, names: &[&str]) -> f64 {
        let mut volume = 0.0f64;
        for name in names {
            if let Some((_, v)) = self.features.iter().find(|(n, _)| n == name) {
                volume = volume.max(*v);
            }
        }
        volume
    }
    fn biome_type(&self, name: &str) -> (f64, f64) {
        if let Some((_, cv, sv)) = self.biome_type_volumes.iter().find(|(n, _, _)| *n == name) {
            (*cv, *sv)
        } else {
            (1.0, 1.0)
        }
    }
}

struct Ctx<'a> {
    host: &'a dyn ClientHost,
    level: LevelRef,
    env: &'a Env,
    active: &'a [(String, bool)],
    dim: usize,
}

impl<'a> Ctx<'a> {
    fn region_active(&self, name: &str) -> bool {
        self.active
            .iter()
            .find(|(n, _)| n == name)
            .is_some_and(|(_, on)| *on)
    }
}

fn current_dimension(dim: usize) -> Option<&'static Dimension> {
    if dim == usize::MAX {
        None
    } else {
        DIMENSIONS.get(dim)
    }
}

fn find_region(dim: usize, name: &str) -> Option<&'static Region> {
    if let Some(d) = current_dimension(dim) {
        if let Some(r) = d.regions.iter().find(|r| r.name == name) {
            return Some(r);
        }
    }
    REGIONS.iter().find(|r| r.name == name)
}

fn eval_region(region: &'static Region, ctx: &Ctx, depth: u8) -> Option<Pick> {
    if let Some(d) = region.dimension {
        let name = current_dimension(ctx.dim).map(|d| d.name);
        if name != Some(d) {
            return None;
        }
    }
    if region.cond.volume <= 0.0 {
        return None;
    }
    cond_value(&region.cond, ctx, depth)
}

fn cond_value(c: &Cond, ctx: &Ctx, depth: u8) -> Option<Pick> {
    let env = ctx.env;
    if env.muted {
        return None;
    }
    if let Some(always) = c.always {
        return if always {
            Some(Pick {
                cv: 1.0,
                sv: c.volume,
                props: props_of(c),
            })
        } else {
            None
        };
    }
    if c.volume <= 0.0 {
        return None;
    }
    if if env.night { c.night <= 0.0 } else { c.day <= 0.0 } {
        return None;
    }
    if let Some(raining) = c.raining {
        if raining != env.raining {
            return None;
        }
    }
    if let Some(overall) = c.overall_raining {
        if overall != env.is_rain_audible_at_surface() {
            return None;
        }
    }
    if let Some(snowing) = c.snowing {
        if snowing != env.snowing {
            return None;
        }
    }
    if let Some(storming) = c.storming {
        if storming != env.thundering {
            return None;
        }
    }
    if !c.bad_features.is_empty() && env.feature(c.bad_features) > 0.0 {
        return None;
    }
    let mut sel = Pick {
        cv: 1.0,
        sv: c.volume,
        props: props_of(c),
    };
    let day_night = if env.night { c.night } else { c.day };
    sel.cv *= day_night;
    if let Some(time) = c.time {
        let v = time_value(time, env);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    for name in c.bad_regions {
        if ctx.region_active(name) {
            return None;
        }
    }
    if !c.regions.is_empty() && depth < 6 {
        let mut highest: Option<Pick> = None;
        for name in c.regions {
            if let Some(region) = find_region(ctx.dim, name) {
                if let Some(sub) = eval_region(region, ctx, depth + 1) {
                    if highest.is_none_or(|h| sub.volume() > h.volume()) {
                        highest = Some(sub);
                    }
                    if highest.is_some_and(|h| h.volume() >= 1.0) {
                        break;
                    }
                }
            }
        }
        match highest {
            Some(h) => sel.mul_volume(&h),
            None => return None,
        }
    }
    if !c.biomes.is_empty() || !c.bad_biomes.is_empty() {
        let mut highest: Option<(f64, f64)> = None;
        for (id, cv, sv) in &env.biome_areas {
            if !c.biomes.is_empty()
                && !c.biomes.iter().any(|p| biome_matches(id, p, ctx.host, ctx.level))
            {
                continue;
            }
            if !c.bad_biomes.is_empty()
                && c.bad_biomes.iter().any(|p| biome_matches(id, p, ctx.host, ctx.level))
            {
                return None;
            }
            if !c.biomes.is_empty() {
                let bt = env.biome_type(c.biome_type.unwrap_or(ENGINE_CFG.default_biome_type));
                let vol = cv * bt.0 * sv * bt.1;
                let cand = (cv * bt.0, sv * bt.1);
                if highest.is_none_or(|h| h.0 * h.1 < vol) {
                    highest = Some(cand);
                }
                if highest.is_some_and(|h| h.0 * h.1 >= 1.0) {
                    break;
                }
            }
        }
        if highest.is_none() && !c.biomes.is_empty() {
            return None;
        }
        if let Some((cv, sv)) = highest {
            sel.cv *= cv;
            sel.sv *= sv;
        }
    }
    if let Some(overall) = c.overall_raining {
        if overall {
            sel.cv *= env.rain_surface_volume;
        }
    }
    if let Some(mm) = c.underwater {
        let v = mm.volume(env.underwater);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.relative_height {
        let v = mm.volume_special(env.rel_min_height, env.rel_height, env.rel_max_height);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.min_height_relative {
        let v = mm.volume(env.rel_min_height);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.max_height_relative {
        let v = mm.volume(env.rel_max_height);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.absolute_height {
        let v = mm.volume(env.abs_height);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.light {
        let v = mm.volume(env.avg_light);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.block_light {
        let v = mm.volume(env.avg_block_light);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.sky_light {
        let v = mm.volume(env.avg_sky_light);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.air {
        let v = mm.volume(env.air);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.sky {
        let v = mm.volume(env.sky);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if !c.features.is_empty() {
        let v = env.feature(c.features);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    if let Some(mm) = c.temperature {
        let v = mm.volume(env.temperature);
        if v <= 0.0 {
            return None;
        }
        sel.cv *= v;
    }
    // The original's entity condition (only the warden region uses it) is not read here.
    if c.has_entity {
        return None;
    }
    if !c.variants.is_empty() {
        let mut best: Option<Pick> = None;
        for variant in c.variants {
            if let Some(sub) = cond_value(variant, ctx, depth) {
                if best.is_none_or(|b| b.volume() < sub.volume()) {
                    best = Some(sub);
                }
            }
        }
        let Some(sub) = best else {
            return None;
        };
        let mut combined = Pick {
            cv: sel.cv * sub.cv,
            sv: sel.sv * sub.sv,
            props: overlay(sel.props, sub.props),
        };
        combined.props = overlay(combined.props, Props::default());
        // Multiply the base and the variant, keeping the variant's properties.
        sel = Pick {
            cv: combined.cv,
            sv: combined.sv,
            props: combined.props,
        };
    }
    Some(sel)
}

// ---------------------------------------------------------------------------
// Random numbers (a small xorshift, seeded from the clock and position)
// ---------------------------------------------------------------------------

static RANDOM_STATE: Mutex<u64> = Mutex::new(0);

fn rand01() -> f64 {
    let mut state = RANDOM_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if *state == 0 {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E3779B97F4A7C15);
        *state = t ^ 0xD1B54A32D192ED03;
    }
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    ((x >> 11) as f64) / ((1u64 << 53) as f64)
}

// ---------------------------------------------------------------------------
// World reads
// ---------------------------------------------------------------------------

fn is_air_id(id: &str) -> bool {
    matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

fn hear_through_id(id: &str) -> bool {
    if is_air_id(id) {
        return true;
    }
    let name = id.split_once(':').map(|(_, n)| n).unwrap_or(id);
    const PASS: &[&str] = &[
        "water", "lava", "grass", "fern", "flower", "leaves", "vine", "torch", "carpet", "snow",
        "moss", "bush", "wheat", "sapling", "sign", "button", "seagrass", "kelp", "coral",
        "bamboo", "sugar_cane", "dripleaf", "lily", "dead_bush", "mushroom", "roots", "sprouts",
        "petal", "crop", "berry", "clover", "azalea", "hanging", "tulip", "daisy", "poppy",
        "orchid", "lilac", "rose", "peony", "sunflower", "vine", "cobweb", "rail", "redstone",
        "tripwire", "pressure_plate", "banner", "head", "skull", "candle", "chain", "lantern",
        "scaffolding", "sweet_berry", "glow_lichen", "layer", "carpet", "door", "fence_gate",
        "trapdoor", "pane", "slab", "stairs", "fence", "wall",
    ];
    PASS.iter().any(|p| name.contains(p))
}

fn scan_terrain(host: &dyn ClientHost, at: [i32; 3]) -> Option<(f64, f64, f64)> {
    let d = ENGINE_CFG.average_height_scan_distance;
    let n = ENGINE_CFG.average_height_scan_count;
    let mut cols = Vec::new();
    for dx in -n..=n {
        for dz in -n..=n {
            cols.push((at[0] + dx * d, at[2] + dz * d));
        }
    }
    let heights = host.client_surface_heights(&cols, Heightmap::MotionBlocking).ok()?;
    let mut sum = 0.0;
    let mut count = 0.0;
    let mut min = f64::MAX;
    let mut max = f64::MIN;
    for top in heights.into_iter().flatten() {
        let y = (top - 1) as f64;
        sum += y;
        count += 1.0;
        min = min.min(y);
        max = max.max(y);
    }
    if count == 0.0 {
        return None;
    }
    Some((sum / count, min, max))
}

struct Distribution {
    /// block id, (weight, key of one state with that id)
    states: HashMap<String, (f64, Option<mod_api::BlockKey>)>,
    total: f64,
}

fn air_weight(distance: i32) -> f64 {
    let mut i = 0usize;
    for &(count, weight) in ENGINE_CFG.air_pocket_groups {
        let count = count.max(0) as usize;
        if distance as usize >= i && (distance as usize) < i + count {
            return weight;
        }
        i += count;
    }
    let _ = &mut i;
    0.0
}

fn air_pocket_volume(r: i32) -> f64 {
    let r = r.max(1) as f64;
    let mut res = 0.0;
    let mut k = r;
    let mut first = true;
    while k > 0.0 {
        let f = if first { 1.0 } else { 8.0 };
        first = false;
        res += f * k * (k + 1.0) * 0.5;
        k -= 1.0;
    }
    res
}

fn scan_air_pocket(host: &dyn ClientHost, level: LevelRef, origin: [i32; 3]) -> Distribution {
    let mut states: HashMap<String, (f64, Option<mod_api::BlockKey>)> = HashMap::new();
    let mut total = 0.0;
    let mut visited: HashSet<[i32; 3]> = HashSet::new();
    let mut queue: VecDeque<([i32; 3], i32)> = VecDeque::new();
    let mut sky_tested: HashSet<(i32, i32)> = HashSet::new();
    let mut sky_counter = 0.0;
    let mut air = 0.0;
    let cap = ENGINE_CFG.air_pocket_count.min(SCAN_CAP);
    let mut steps = 0usize;
    let mut faces = 0usize;
    let mut light_sum = 0.0;
    let mut block_sum = 0.0;
    let mut sky_sum = 0.0;
    queue.push_back((origin, 0));
    visited.insert(origin);
    while let Some((pos, dist)) = queue.pop_front() {
        if steps >= cap {
            break;
        }
        steps += 1;
        if !level.is_loaded(host, pos) {
            continue;
        }
        let Some(block) = level.block(host, pos) else {
            continue;
        };
        let id = block.id(host);
        let solid = !hear_through_id(&id);
        let column = (pos[0], pos[2]);
        if sky_tested.insert(column) {
            let open = level
                .brightness(host, LightLayer::Sky, [pos[0], pos[1] + 1, pos[2]])
                .is_some_and(|b| b >= 15);
            if open {
                if dist < ENGINE_CFG.sky_distance {
                    sky_counter += (ENGINE_CFG.sky_distance - dist) as f64;
                }
                if dist < ENGINE_CFG.air_sky_distance {
                    air += (1.0 - dist as f64 / ENGINE_CFG.air_sky_distance as f64)
                        * ENGINE_CFG.air_sky_weight;
                }
            }
        }
        if !solid {
            if dist < ENGINE_CFG.air_distance {
                air += 1.0;
            }
            let factor = air_weight(dist);
            if factor > 0.0 {
                total += factor;
                let entry = states.entry(id).or_insert((0.0, Some(block)));
                entry.0 += factor;
            }
            let next = dist + 1;
            for d in 0..6 {
                let np = match d {
                    0 => [pos[0] + 1, pos[1], pos[2]],
                    1 => [pos[0] - 1, pos[1], pos[2]],
                    2 => [pos[0], pos[1] + 1, pos[2]],
                    3 => [pos[0], pos[1] - 1, pos[2]],
                    4 => [pos[0], pos[1], pos[2] + 1],
                    _ => [pos[0], pos[1], pos[2] - 1],
                };
                if visited.insert(np) {
                    queue.push_back((np, next));
                }
            }
        } else {
            let factor = air_weight(dist);
            if factor > 0.0 {
                total += factor;
                let entry = states.entry(id).or_insert((0.0, Some(block)));
                entry.0 += factor;
            }
            if faces < FACE_CAP {
                for d in 0..6 {
                    let np = match d {
                        0 => [pos[0] + 1, pos[1], pos[2]],
                        1 => [pos[0] - 1, pos[1], pos[2]],
                        2 => [pos[0], pos[1] + 1, pos[2]],
                        3 => [pos[0], pos[1] - 1, pos[2]],
                        4 => [pos[0], pos[1], pos[2] + 1],
                        _ => [pos[0], pos[1], pos[2] - 1],
                    };
                    let b = level.brightness(host, LightLayer::Block, np).unwrap_or(0) as f64;
                    let s = level.brightness(host, LightLayer::Sky, np).unwrap_or(0) as f64;
                    light_sum += b.max(s);
                    block_sum += b;
                    sky_sum += s;
                    faces += 1;
                }
            }
        }
    }
    let max_air = air_pocket_volume(ENGINE_CFG.air_distance);
    let raw_air = air / max_air;
    let air_norm = if raw_air < ENGINE_CFG.air_min {
        0.0
    } else if raw_air > ENGINE_CFG.air_max {
        1.0
    } else {
        (raw_air - ENGINE_CFG.air_min) / (ENGINE_CFG.air_max - ENGINE_CFG.air_min)
    };
    let sky_norm = if sky_counter < ENGINE_CFG.sky_min_count {
        0.0
    } else if sky_counter > ENGINE_CFG.sky_max_count {
        1.0
    } else {
        (sky_counter - ENGINE_CFG.sky_min_count)
            / (ENGINE_CFG.sky_max_count - ENGINE_CFG.sky_min_count)
    };
    let _ = air_norm;
    let _ = sky_norm;
    Distribution {
        states,
        total: total.max(1e-9),
    }
    .with_air(air_norm, sky_norm, faces, light_sum, block_sum, sky_sum)
}

impl Distribution {
    fn with_air(
        mut self,
        _air: f64,
        _sky: f64,
        faces: usize,
        light: f64,
        block: f64,
        sky: f64,
    ) -> Self {
        let f = faces.max(1) as f64;
        self.states.insert(
            "\u{0}stats".to_owned(),
            (
                if faces == 0 { 15.0 } else { light / f },
                None,
            ),
        );
        self.states.insert(
            "\u{0}blocklight".to_owned(),
            (if faces == 0 { 15.0 } else { block / f }, None),
        );
        self.states.insert(
            "\u{0}skylight".to_owned(),
            (if faces == 0 { 15.0 } else { sky / f }, None),
        );
        self.states.insert("\u{0}air".to_owned(), (_air, None));
        self.states.insert("\u{0}sky".to_owned(), (_sky, None));
        self
    }
}

fn stat(dist: &Distribution, name: &str) -> f64 {
    dist.states
        .get(&format!("\u{0}{name}"))
        .map(|(v, _)| *v)
        .unwrap_or(0.0)
}

fn group_matches(name: &str, id: &str, key: Option<mod_api::BlockKey>, host: &dyn ClientHost, depth: u8) -> bool {
    if depth > 6 {
        return false;
    }
    let Some(group) = BLOCK_GROUPS.iter().find(|g| g.name == name) else {
        return false;
    };
    for entry in group.entries {
        match entry {
            BlockEntry::Exact(e) => {
                if id == *e {
                    return true;
                }
            }
            BlockEntry::Tag(tag) => {
                if let Some(k) = key {
                    if host.block_in_tag(k, tag).unwrap_or(false) {
                        return true;
                    }
                }
            }
            BlockEntry::Group(g) => {
                if group_matches(g, id, key, host, depth + 1) {
                    return true;
                }
            }
        }
    }
    false
}

fn distribution_of(dist: &Distribution, groups: &[&str], host: &dyn ClientHost) -> (f64, f64) {
    let mut count = 0.0;
    for (id, (weight, key)) in &dist.states {
        if id.starts_with('\u{0}') {
            continue;
        }
        if groups
            .iter()
            .any(|g| group_matches(g, id, *key, host, 0))
        {
            count += weight;
        }
    }
    (count, count / dist.total)
}

fn sel_volume(sel: &data::Sel, dist: &Distribution, host: &dyn ClientHost) -> f64 {
    let mut volume = 1.0;
    if sel.low_weight.is_some()
        || sel.high_weight.is_some()
        || sel.low_count.is_some()
        || sel.high_count.is_some()
    {
        let (count, percentage) = distribution_of(dist, sel.groups, host);
        if let Some(low) = sel.low_weight {
            if low > percentage {
                return 0.0;
            }
        }
        if let Some(high) = sel.high_weight {
            if high >= percentage {
                let low = sel.low_weight.unwrap_or(0.0);
                volume *= (percentage - low) / (high - low);
            }
        }
        if let Some(low) = sel.low_count {
            if low > count {
                return 0.0;
            }
        }
        if let Some(high) = sel.high_count {
            if high >= count {
                let low = sel.low_count.unwrap_or(0.0);
                volume *= (count - low) / (high - low);
            }
        }
    }
    for and in sel.and {
        volume *= sel_volume(and, dist, host);
    }
    if !sel.or.is_empty() {
        let mut or_volume = 0.0f64;
        for or in sel.or {
            or_volume = or_volume.max(sel_volume(or, dist, host));
        }
        volume *= or_volume;
    }
    for not in sel.not {
        if sel_volume(not, dist, host) > 0.0 {
            return 0.0;
        }
    }
    volume
}

fn feature_volumes(dist: &Distribution, host: &dyn ClientHost) -> Vec<(&'static str, f64)> {
    let mut out = Vec::new();
    for feature in FEATURES {
        let v = sel_volume(&feature.sel, dist, host);
        if v > 0.0 {
            out.push((feature.name, v.clamp(0.0, 1.0)));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Sound state
// ---------------------------------------------------------------------------

struct SoundRun {
    sound: &'static Sound,
    key: String,
    aimed_cv: f64,
    aimed_out: f64,
    cur_cv: f64,
    cur_out: f64,
    aimed_pitch: f64,
    props: Props,
    handle: Option<SoundRef>,
    playing: bool,
    ending: bool,
    elapsed: i32,
    duration: i32,
    pause_timer: i32,
    last_fade: f32,
    file_index: usize,
}

impl SoundRun {
    fn new(sound: &'static Sound, key: String) -> Self {
        Self {
            sound,
            key,
            aimed_cv: 0.0,
            aimed_out: 0.0,
            cur_cv: 0.0,
            cur_out: 0.0,
            aimed_pitch: 1.0,
            props: props_of(&sound.cond),
            handle: None,
            playing: false,
            ending: false,
            elapsed: 0,
            duration: -1,
            pause_timer: -1,
            last_fade: 0.0,
            file_index: 0,
        }
    }
    fn audible(&self) -> bool {
        self.cur_cv > 0.0001 || self.aimed_cv > 0.0001 || self.cur_out > 0.0001
    }
    fn fade_in(&self) -> f64 {
        self.props
            .fade_in_volume
            .or(self.props.fade_volume)
            .unwrap_or(ENGINE_CFG.fade_volume)
    }
    fn fade_out(&self) -> f64 {
        self.props
            .fade_out_volume
            .or(self.props.fade_volume)
            .unwrap_or(ENGINE_CFG.fade_volume)
    }
    fn mute(&self) -> f64 {
        self.props.mute.map(|m| m * self.cur_cv).unwrap_or(0.0)
    }
    fn priority(&self) -> f64 {
        self.props.mute_priority.unwrap_or(0.0)
    }
    fn pick_file(&self, except: Option<usize>) -> usize {
        let n = self.sound.files.len();
        if n == 0 {
            return 0;
        }
        if n == 1 {
            return 0;
        }
        let chances = self.sound.chances;
        for _ in 0..8 {
            let raw = if chances.len() == n {
                let total: f64 = chances.iter().sum();
                let mut r = rand01() * total;
                let mut idx = n - 1;
                for (i, c) in chances.iter().enumerate() {
                    if r <= *c {
                        idx = i;
                        break;
                    }
                    r -= *c;
                }
                idx
            } else {
                ((rand01() * n as f64) as usize).min(n - 1)
            };
            if Some(raw) != except {
                return raw;
            }
        }
        let base = except.unwrap_or(0);
        (base + 1) % n
    }
    fn start(&mut self, host: &dyn ClientHost) {
        let n = self.sound.files.len();
        if n == 0 {
            self.pause_timer = 40;
            return;
        }
        let idx = self.pick_file(None);
        self.file_index = idx;
        self.start_index(host, idx);
    }
    fn start_index(&mut self, host: &dyn ClientHost, idx: usize) {
        let event = self.sound.files[idx];
        let looping = self.props.length.is_some()
            || (self.props.pause.is_none() && self.sound.files.len() == 1);
        let pitch = self.aimed_pitch.clamp(0.5, 2.0) as f32;
        let mut play = SoundPlay::at(event, SoundSource::Ambient, [0.0; 3])
            .relative()
            .with_volume(0.0)
            .with_pitch(pitch);
        if looping {
            play = play.looping(0);
        }
        match host.play_local_sound(&play, 0) {
            Some(handle) => {
                self.handle = Some(handle);
                self.playing = true;
                self.ending = false;
                self.elapsed = 0;
                self.last_fade = 0.0;
                self.duration = match self.props.length {
                    Some(len) => len.random() as i32,
                    None => -1,
                };
                if self.duration > 0 && self.duration < 4 {
                    self.duration = 4;
                }
            }
            None => {
                self.playing = false;
                self.handle = None;
                self.pause_timer = 40;
            }
        }
    }
    fn stop_now(&mut self, host: &dyn ClientHost) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.stop(host);
        }
        self.playing = false;
        self.ending = false;
        self.elapsed = 0;
        self.duration = -1;
        self.pause_timer = -1;
        self.last_fade = 0.0;
    }
}

struct RegionRun {
    region: &'static Region,
    active: bool,
    sounds: Vec<SoundRun>,
}

impl RegionRun {
    fn build(region: &'static Region) -> Self {
        let mut sounds: Vec<SoundRun> = Vec::new();
        for sound in region.sounds {
            sounds.push(SoundRun::new(sound, format!("{}.{}", region.name, sound.name)));
        }
        for collection in region.collections {
            if let Some(col) = COLLECTIONS.iter().find(|c| c.name == *collection) {
                for sound in col.sounds {
                    sounds.push(SoundRun::new(
                        sound,
                        format!("{}.{}.{}", collection, region.name, sound.name),
                    ));
                }
            }
        }
        Self {
            region,
            active: false,
            sounds,
        }
    }
}

struct Engine {
    timer: i32,
    env: Env,
    regions: Vec<RegionRun>,
    active_snapshot: Vec<(String, bool)>,
    hand_pitch: f64,
}

impl Engine {
    const fn new() -> Self {
        Self {
            timer: 0,
            env: Env::new(),
            regions: Vec::new(),
            active_snapshot: Vec::new(),
            hand_pitch: 1.0,
        }
    }
    fn stop_all(&mut self, host: &dyn ClientHost) {
        for region in &mut self.regions {
            for sound in &mut region.sounds {
                sound.stop_now(host);
            }
            region.active = false;
        }
        self.active_snapshot.clear();
    }
    fn rebuild(&mut self, host: &dyn ClientHost, dim: usize) {
        self.stop_all(host);
        self.regions.clear();
        if let Some(d) = current_dimension(dim) {
            for region in d.regions {
                self.regions.push(RegionRun::build(region));
            }
        }
        for region in REGIONS {
            self.regions.push(RegionRun::build(region));
        }
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

fn load_settings(host: &dyn Host) {
    if LOADED.swap(true, Ordering::Relaxed) {
        return;
    }
    let enabled = host
        .setting(MOD_ID, "engine")
        .is_none_or(|v| !matches!(v.trim(), "off" | "false" | "0"));
    let volume = host
        .setting(MOD_ID, "volume")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| (0.0..=1.0).contains(v))
        .unwrap_or(1.0);
    ENABLED.store(enabled, Ordering::Relaxed);
    if let Ok(mut guard) = VOLUME.lock() {
        *guard = volume;
    }
}

fn volume_setting() -> f64 {
    VOLUME.lock().map(|v| *v).unwrap_or(1.0)
}

// ---------------------------------------------------------------------------
// The engine step (called once a client tick from `music_layers`)
// ---------------------------------------------------------------------------

fn tick(host: &dyn ClientHost) {
    load_settings(host);
    let Ok(mut engine) = ENGINE.lock() else {
        return;
    };
    if !ENABLED.load(Ordering::Relaxed) {
        if engine.regions.iter().any(|r| r.active || r.sounds.iter().any(|s| s.playing)) {
            engine.stop_all(host);
        }
        engine.timer = 0;
        return;
    }
    let Some(player) = host.local_player() else {
        if engine.regions.iter().any(|r| r.active) {
            engine.stop_all(host);
        }
        return;
    };
    let Some(eye) = player.entity().eye_position(host) else {
        return;
    };
    let Some(dimension) = player.dimension(host) else {
        return;
    };
    let dimension = dimension.to_string();
    let Some(level) = host.level(&dimension) else {
        return;
    };
    let at = [
        eye[0].floor() as i32,
        eye[1].floor() as i32,
        eye[2].floor() as i32,
    ];
    if !level.is_loaded(host, at) {
        return;
    }

    // Which dimension rule matches: the first dimension of the original's table, else silent.
    let dim_idx = DIMENSIONS
        .iter()
        .position(|d| dimension_matches(d, &dimension))
        .unwrap_or(usize::MAX);
    if engine.env.dimension != dim_idx {
        engine.env.dimension = dim_idx;
        engine.env.silent = dim_idx == usize::MAX;
        engine.rebuild(host, dim_idx);
        engine.timer = 0;
    }
    let dim = current_dimension(dim_idx);

    engine.timer = engine.timer.wrapping_add(1);
    let timer = engine.timer;

    // Slow scan every `environment-tick-time` ticks: terrain, air pocket, biome areas.
    if timer % ENGINE_CFG.environment_tick_time == 0 {
        let terrain = scan_terrain(host, at).unwrap_or((60.0, 60.0, 60.0));
        let avg = terrain.0;
        engine.env.abs_height = eye[1];
        engine.env.rel_height = eye[1] - avg;
        engine.env.rel_min_height = eye[1] - terrain.2;
        engine.env.rel_max_height = eye[1] - terrain.1;
        // biome volume comes from the dimension's biome selector
        let biome_volume = {
            let ctx = Ctx {
                host,
                level,
                env: &engine.env,
                active: &engine.active_snapshot,
                dim: dim_idx,
            };
            dim.and_then(|d| d.biome_selector)
                .and_then(|c| cond_value(&c, &ctx, 0))
                .map(|s| (s.cv, s.sv))
        };
        if let Some((b_cv, b_sv)) = biome_volume {
            if b_cv * b_sv > 0.0 {
                let mut areas: HashMap<String, f64> = HashMap::new();
                let mut rain_volume = 0.0f64;
                let reach = ENGINE_CFG.biome_scan_count * ENGINE_CFG.biome_scan_distance;
                let squared = (reach * 2) as f64;
                let squared = (squared * squared).max(1.0);
                let center = [at[0], at[1], at[2]];
                for dx in -ENGINE_CFG.biome_scan_count..=ENGINE_CFG.biome_scan_count {
                    for dz in -ENGINE_CFG.biome_scan_count..=ENGINE_CFG.biome_scan_count {
                        let pos = [
                            center[0] + dx * ENGINE_CFG.biome_scan_distance,
                            center[1],
                            center[2] + dz * ENGINE_CFG.biome_scan_distance,
                        ];
                        if !level.is_loaded(host, pos) {
                            continue;
                        }
                        let Some(biome) = level.client_biome(host, pos) else {
                            continue;
                        };
                        let ox = (pos[0] - center[0]) as f64;
                        let oz = (pos[2] - center[2]) as f64;
                        let dist_sqr = ox * ox + oz * oz;
                        let cond = ((1.0 - dist_sqr / squared).max(0.0) * b_cv).min(1.0);
                        let entry = areas.entry(biome.clone()).or_insert(0.0);
                        if cond > *entry {
                            *entry = cond;
                        }
                        if engine.env.raining {
                            let short = biome.split_once(':').map(|(_, b)| b).unwrap_or(&biome);
                            let cold = ["snow", "frozen", "ice", "taiga", "cold", "arctic", "glacier"]
                                .iter()
                                .any(|w| short.contains(w));
                            if !cold {
                                rain_volume = rain_volume.max(cond * b_sv);
                            }
                        }
                    }
                }
                let mut list: Vec<(String, f64, f64)> = areas
                    .into_iter()
                    .map(|(id, cv)| (id, cv, b_sv))
                    .collect();
                list.sort_by(|a, b| (b.1 * b.2).partial_cmp(&(a.1 * a.2)).unwrap_or(std::cmp::Ordering::Equal));
                engine.env.biome_areas = list;
                engine.env.rain_surface_volume = rain_volume;
            } else {
                engine.env.biome_areas.clear();
                engine.env.rain_surface_volume = 0.0;
            }
        } else {
            engine.env.biome_areas.clear();
            engine.env.rain_surface_volume = 0.0;
        }
        let dist = scan_air_pocket(host, level, at);
        engine.env.avg_light = stat(&dist, "stats");
        engine.env.avg_block_light = stat(&dist, "blocklight");
        engine.env.avg_sky_light = stat(&dist, "skylight");
        engine.env.air = stat(&dist, "air");
        engine.env.sky = stat(&dist, "sky");
        engine.env.features = feature_volumes(&dist, host);
    }

    // Fast environment and the mod's sound tick every `sound-tick-time` ticks.
    if timer % ENGINE_CFG.sound_tick_time == 0 {
        // clock: vanilla day time 0 is 06:00
        let day_time = level.day_time(host).unwrap_or(0).rem_euclid(24000) as f64;
        let hour = (day_time / 1000.0 + 6.0) % 24.0;
        engine.env.hour = hour;
        engine.env.night = !(6.0..18.0).contains(&hour);
        let (rain, thunder) = level.weather(host).unwrap_or((0.0, 0.0));
        engine.env.raining = rain > 0.0;
        engine.env.thundering = thunder > 0.0;
        let eye_biome = level.client_biome(host, at);
        if let Some(biome) = &eye_biome {
            if let Some(props) = level.biome_properties(host, biome) {
                engine.env.temperature = props.temperature as f64;
            }
        }
        engine.env.snowing = engine.env.raining && engine.env.temperature < 0.15;
        // underwater depth
        let mut depth = 0.0f64;
        if let Some(block) = level.block(host, at) {
            if block.id(host).contains("water") {
                let mut y = at[1];
                while y < at[1] + 64 {
                    if let Some(b) = level.block(host, [at[0], y, at[2]]) {
                        if b.id(host).contains("water") {
                            depth += 1.0;
                            y += 1;
                            continue;
                        }
                    }
                    break;
                }
            }
        }
        engine.env.underwater = depth;

        // the dimension's overrides and biome-type selectors
        let d = current_dimension(dim_idx);
        engine.env.muted = d.is_none_or(|d| d.mute);
        if let Some(d) = d {
            if let Some(n) = d.night {
                engine.env.night = n;
            }
            if let Some(r) = d.rain {
                engine.env.raining = r;
            }
            if let Some(s) = d.storm {
                engine.env.thundering = s;
            }
        }
        let mut types: Vec<(&'static str, f64, f64)> = Vec::new();
        if let Some(d) = d {
            for (name, selector) in [("surface", d.surface_selector), ("underground", d.underground_selector)] {
                if let Some(selector) = selector {
                    let ctx = Ctx {
                        host,
                        level,
                        env: &engine.env,
                        active: &engine.active_snapshot,
                        dim: dim_idx,
                    };
                    match cond_value(&selector, &ctx, 0) {
                        Some(sel) => types.push((name, sel.cv, sel.sv)),
                        None => types.push((name, 0.0, 0.0)),
                    }
                }
            }
        }
        engine.env.biome_type_volumes = types;
        let env_now = engine.env.clone();
        let active_now = engine.active_snapshot.clone();

        // Category selections, computed once a tick.
        let mut cats: HashMap<&'static str, Option<Pick>> = HashMap::new();
        let ctx = Ctx {
            host,
            level,
            env: &env_now,
            active: &active_now,
            dim: dim_idx,
        };
        for cat in CATEGORIES {
            let sel = category_sel(cat, &ctx, &mut cats, 0);
            cats.insert(cat.name, sel);
        }
        let mod_volume = volume_setting();
        // Tick every region and its sounds.
        let mut now_active: Vec<(String, bool)> = Vec::new();
        for region in &mut engine.regions {
            let region_sel = {
                let ctx2 = Ctx {
                    host,
                    level,
                    env: &env_now,
                    active: &active_now,
                    dim: dim_idx,
                };
                eval_region(region.region, &ctx2, 0)
            };
            let mut any = false;
            for sound in &mut region.sounds {
                match region_sel {
                    Some(rsel) => {
                        let base = {
                            let ctx2 = Ctx {
                                host,
                                level,
                                env: &env_now,
                                active: &active_now,
                                dim: dim_idx,
                            };
                            cond_value(&sound.sound.cond, &ctx2, 0)
                        };
                        let mut chosen = base;
                        if let Some(b) = chosen {
                            if !sound.sound.categories.is_empty() {
                                let mut ok = true;
                                let mut cv = b.cv;
                                let mut sv = b.sv;
                                let mut props = Props::default();
                                for name in sound.sound.categories {
                                    match cats.get(name).and_then(|c| *c) {
                                        Some(cs) => {
                                            cv *= cs.cv;
                                            sv *= cs.sv;
                                            props = overlay(props, cs.props);
                                        }
                                        None => {
                                            ok = false;
                                            break;
                                        }
                                    }
                                }
                                if !ok {
                                    chosen = None;
                                } else {
                                    // the sound's own settings win over the category's
                                    props = overlay(props, b.props);
                                    chosen = Some(Pick { cv, sv, props });
                                }
                            }
                        }
                        match chosen {
                            Some(s) => {
                                let total_cv = rsel.cv * s.cv;
                                let total_sv = rsel.sv * s.sv;
                                let props = overlay(rsel.props, s.props);
                                let mut pitch = props.pitch.unwrap_or(1.0);
                                if let Some(up) = props.underwater_pitch {
                                    let mut max = up.max;
                                    if max <= up.min {
                                        max = up.min + 1.0;
                                    }
                                    pitch += env_now.underwater / (max - up.min) * up.factor;
                                }
                                sound.aimed_cv = total_cv;
                                sound.aimed_out =
                                    (total_cv * total_sv).clamp(0.0, 4.0) * mod_volume;
                                sound.aimed_pitch = pitch.clamp(0.5, 2.0);
                                sound.props = props;
                            }
                            None => {
                                sound.aimed_cv = 0.0;
                                sound.aimed_out = 0.0;
                            }
                        }
                    }
                    None => {
                        sound.aimed_cv = 0.0;
                        sound.aimed_out = 0.0;
                    }
                }
                if sound.props.length.is_none() {
                    // length comes from the selection; keep the last one otherwise
                }
                if sound.audible() || sound.playing {
                    any = true;
                }
            }
            region.active = any;
            now_active.push((region.region.name.to_owned(), any));
        }
        engine.active_snapshot = now_active;
    }

    // Fast tick every client tick: ease the volumes, follow and fade the sounds.
    fast_tick(host, &mut engine);
}

fn category_sel(
    cat: &'static Category,
    ctx: &Ctx,
    cats: &mut HashMap<&'static str, Option<Pick>>,
    depth: u8,
) -> Option<Pick> {
    if let Some(found) = cats.get(cat.name) {
        return *found;
    }
    if depth > 8 {
        return None;
    }
    let mut sel = cond_value(&cat.cond, ctx, 0);
    if let Some(mut s) = sel {
        if let Some(parent_name) = cat.parent {
            if let Some(parent) = CATEGORIES.iter().find(|c| c.name == parent_name) {
                match category_sel(parent, ctx, cats, depth + 1) {
                    Some(ps) => {
                        s.cv *= ps.cv;
                        s.sv *= ps.sv;
                        s.props = overlay(s.props, ps.props);
                        sel = Some(s);
                    }
                    None => sel = None,
                }
            }
        }
    }
    cats.insert(cat.name, sel);
    sel
}

fn fast_tick(host: &dyn ClientHost, engine: &mut Engine) {
    // mutes: (priority, amount) of every audible sound
    let mut mutes: Vec<(f64, f64)> = Vec::new();
    for region in &engine.regions {
        for sound in &region.sounds {
            if sound.audible() || sound.playing {
                let m = sound.mute();
                if m > 0.0 {
                    mutes.push((sound.priority(), m));
                }
            }
        }
    }
    mutes.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    for region in &mut engine.regions {
        for sound in &mut region.sounds {
            // ease the condition and output volumes
            let fade_in = sound.fade_in();
            let fade_out = sound.fade_out();
            if sound.cur_cv < sound.aimed_cv {
                sound.cur_cv = (sound.cur_cv + fade_in.min(sound.aimed_cv - sound.cur_cv)).min(sound.aimed_cv);
            } else if sound.cur_cv > sound.aimed_cv {
                sound.cur_cv = (sound.cur_cv - fade_out.min(sound.cur_cv - sound.aimed_cv)).max(sound.aimed_cv);
            }
            if sound.cur_out < sound.aimed_out {
                sound.cur_out = (sound.cur_out + fade_in.min(sound.aimed_out - sound.cur_out)).min(sound.aimed_out);
            } else if sound.cur_out > sound.aimed_out {
                sound.cur_out = (sound.cur_out - fade_out.min(sound.cur_out - sound.aimed_out)).max(sound.aimed_out);
            }
            if sound.cur_cv < 0.0005 && sound.aimed_cv <= 0.0 {
                sound.cur_cv = 0.0;
            }
            if sound.cur_out < 0.0005 && sound.aimed_out <= 0.0 {
                sound.cur_out = 0.0;
            }

            let dead = sound.cur_cv <= 0.0 && sound.cur_out <= 0.0 && sound.aimed_cv <= 0.0 && sound.aimed_out <= 0.0;
            if dead {
                if sound.handle.is_some() || sound.playing {
                    sound.stop_now(host);
                }
                continue;
            }

            // the mute of the sounds with a higher priority (or all, for a sound with none)
            let mut mute = 0.0f64;
            let own_mute = sound.props.mute.unwrap_or(0.0);
            for &(priority, amount) in &mutes {
                if sound.priority() < priority || own_mute == 0.0 {
                    mute = mute.max(amount);
                } else {
                    break;
                }
            }
            let target = (sound.cur_out * (1.0 - mute)).clamp(0.0, 4.0) as f32;

            if !sound.playing {
                if sound.pause_timer > 0 {
                    sound.pause_timer -= 1;
                    continue;
                }
                if sound.cur_cv > 0.0005 || sound.cur_out > 0.0005 {
                    sound.start(host);
                }
                continue;
            }

            if sound.ending {
                if let Some(handle) = sound.handle {
                    if handle.state(host) == Some(SoundState::Stopped) {
                        sound.handle = None;
                        sound.playing = false;
                        sound.ending = false;
                    }
                }
                continue;
            }

            match sound.handle {
                Some(handle) => {
                    let state = handle.state(host);
                    if state == Some(SoundState::Stopped) {
                        sound.handle = None;
                        sound.playing = false;
                        sound.elapsed = 0;
                        sound.duration = -1;
                        let pause = sound.props.pause.map(|p| p.random()).unwrap_or(0.0) as i32;
                        sound.pause_timer = if pause > 0 { pause } else { 5 };
                        continue;
                    }
                    // follow the target volume
                    if (target - sound.last_fade).abs() > 0.02 {
                        let _ = handle.fade(host, target, 4);
                        sound.last_fade = target;
                    }
                    sound.elapsed += 1;
                    if sound.duration > 0 && sound.elapsed >= sound.duration {
                        if sound.props.pause.is_none() && sound.sound.files.len() > 1 {
                            // transition to another take
                            let transition = sound.props.transition.unwrap_or(60).clamp(2, 600) as u32;
                            let _ = handle.fade(host, 0.0, transition);
                            let next = sound.pick_file(Some(sound.file_index));
                            sound.start_index(host, next);
                        } else {
                            let _ = handle.fade(host, 0.0, 5);
                            sound.ending = true;
                        }
                    }
                }
                None => {
                    sound.playing = false;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Hooks
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, registrar: &mut dyn Registrar, _context: &RegistrationContext) {
        let _ = registrar.register_setting(
            SettingSpec::toggle("engine", "ambientsounds.setting.engine", true)
                .tooltip("ambientsounds.setting.engine.tooltip"),
        );
        let _ = registrar.register_setting(
            SettingSpec::range(
                "volume",
                "ambientsounds.setting.volume",
                0.0,
                1.0,
                0.01,
                1.0,
            )
            .tooltip("ambientsounds.setting.volume.tooltip"),
        );
    }

    fn music_layers(&self, host: &dyn ClientHost, _event: &mut MusicLayersEvent<'_>) {
        tick(host);
    }

    fn client_level_load(&self, host: &mut dyn ClientHost, _event: &mut ClientLevelLoadEvent<'_>) {
        if let Ok(mut engine) = ENGINE.lock() {
            engine.stop_all(host);
            engine.timer = 0;
            engine.env.dimension = usize::MAX;
        }
    }
}
