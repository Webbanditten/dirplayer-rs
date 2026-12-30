//! Habbo room depth (Habbo fork; on with the external param `habbo_room_depth=1`, guest rooms only).
//!
//! The Habbo client gives every room sprite `locZ = 1000 * (x + y + 1) + zshift`: the diagonal of the object's
//! origin tile plus a per-layer offset from the furni's `.props`. That is right for things that share a tile (an
//! avatar sits between a chair's back, zshift -30, and its arms, +30) but wrong between neighbours: a furni's size
//! doesn't count, so a chair behind the second tile of a 2-tile shelf has the shelf's depth, and the layers of two
//! furni on the same diagonal interleave (a chair's arm over a gate's post, the gate over the chair's seat).
//!
//! This pass re-orders the sprites of the room's furni (`pActiveObjList` of "Room Component Class") and avatars/pets
//! (`pUserObjList`) when drawing, from the objects' floor footprints:
//! - sprites of objects on separate tiles that both stand on the room floor: the object behind (by footprint) first;
//!   side by side (touching at most at a corner, so the footprints can't tell) the whole object whose frontmost layer
//!   the client draws last in front: parts that reach beyond their tile (a bear sofa's head) stay where Sulake put
//!   them, without the two objects' layers interleaving;
//! - sprites of objects that share a tile: as the client ordered them (`locZ`), so sitting and lying stay as they are,
//!   and so do stacks (builders hide helper furni inside them);
//! - stacked furni (not standing on the room floor), objects at different heights, and light and shadow effects
//!   (additive and subtractive inks, nearly transparent layers) against other objects, as the client ordered them:
//!   builders tune stacks against the client's order (helper furni hidden inside them). Two exceptions, where the
//!   client's 1000 per height unit draws stacked furni over what stands in front of them: an object on the floor in
//!   front of stacked furni (by footprint) is drawn in front, unless a stack stands on its tiles (then it is a helper,
//!   like the plants under a casino's gold bars), and objects on separate tiles with the same depth go by footprint;
//! - in rooms drawn at 32 px, objects that share a tile go by the depth the client gives them in 64 px rooms (at 32 px
//!   it leaves height out, so a stack's layers tie and the sprite channel, which depends on the rooms visited
//!   before, decides);
//! - a canopy (a parasol's: a layer set in front of its furni's own tiles, up in the air and wider than them) is drawn
//!   over the Habbos and seats it reaches over, though they stand in front of its pole;
//! - a Habbo on a raised seat is drawn behind the seat's layers that are set to the seat's height or more (the arm of
//!   xmas11_luxsofa*, the back of gothic_sofa): the client takes up to 6 off every layer, and they lost by that;
//! - an object's own layers keep their order; floor layers (shadows, carpets: far below their object) stay first.
//! The sorted sprites take the depth values they had, in the new order, so walls, wall items and the interface keep
//! their places; sprites the client keeps right next to an object's sprite (matte, shadow, sign) follow it, except
//! the sprites of wall items and passive objects, whose depth can land next to a furni's by chance.
//! Lingo still sees its own `locZ`: only the draw and click order changes. Public rooms are left alone (their masks
//! have fixed depths).

use std::cell::RefCell;
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::rc::Rc;

use crate::director::lingo::datum::Datum;
use crate::player::allocator::{DatumAllocatorTrait, ScriptInstanceAllocatorTrait};
use crate::player::geometry::IntRect;
use crate::player::score::get_concrete_sprite_rect;
use crate::player::sprite::Sprite;
use crate::player::script::ScriptInstance;
use crate::player::script_ref::ScriptInstanceRef;
use crate::player::symbols::symbol::Symbol;
use crate::player::DirPlayer;

/// Sort key scale: a depth value times this, plus the position in the new order, plus a slot for attached sprites.
const KEY_SCALE: i64 = 1 << 20;
const ATTACH_SLOT: i64 = 16;
/// Sprites at most this far from an object's sprite, and not in any object, follow it (matte +1, shadow -3, ...).
const ATTACH_RANGE: i32 = 4;
/// A furni layer this far below its object's base depth is a floor layer (shadow -4000, carpet -32001).
const FLOOR_OFFSET: i64 = -1500;
/// Objects on separate tiles are ordered by footprint only when they stand at the same height.
const SAME_LEVEL: f64 = 0.05;
/// Light and shadow effects keep the client's order against other objects: additive and subtractive inks (a lamp's
/// halo, a rainbow's light; they reach far beyond their furni and Sulake placed them with zshift) and nearly
/// transparent layers.
const EFFECT_INKS: [i32; 4] = [33, 34, 35, 38];
const EFFECT_BLEND_BELOW: i32 = 40;
/// Sprites wider or taller than this (pixels) are treated like effects.
const HUGE_SPRITE: i32 = 400;
/// A Habbo resting at least this much (depth: 1000 per height unit) above a plain chair is on a raised seat.
const RAISED_SEAT: i32 = 100;
/// Set this much further in front than a canopy = on the next tile (1000 a tile; a canopy is set up to 100 past its
/// last tile, a chair's back up to 50 behind its own).
const NEXT_TILE: i32 = 850;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Furni,
    User,
}

/// A room object: its floor footprint (tiles x0..=x1, y0..=y1) and height.
#[derive(Clone, Debug)]
pub struct Obj {
    pub kind: Kind,
    pub x0: i32,
    pub x1: i32,
    pub y0: i32,
    pub y1: i32,
    pub h: f64,
    /// Standing on the room's floor (not stacked on other furni): only these are ordered by footprint.
    pub on_floor: bool,
}

/// One of an object's sprites.
#[derive(Clone, Debug)]
pub struct Spr {
    pub channel: usize,
    pub obj: usize,
    /// The sprite's own `locZ`.
    pub z: i32,
    /// Its depth with height: its `locZ`, plus 1000 per height unit as the client adds it in 64 px rooms, when the
    /// room is drawn at 32 px, where the client leaves height out. Orders objects that share a tile (stacks).
    pub oz: i32,
    pub rect: IntRect,
    pub floor: bool,
    /// A light or shadow effect layer (see EFFECT_INKS).
    pub effect: bool,
    /// The depth its maker set, height included as in `oz`: a furni layer's tile plus its zshift, a Habbo's tile plus
    /// its resting height. The client draws with a little less or more (a furni's layers -6, -5, -4..., a Habbo +2).
    pub set: i32,
    /// How much of a Habbo's `oz` and `set` is its resting height (0 on a plain chair or standing).
    pub rest: i32,
    /// A canopy: see `is_canopy`.
    pub canopy: bool,
}

impl Obj {
    fn shares_tiles(&self, o: &Obj) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
}

/// Which of two objects on separate tiles is drawn first (Less = `a` first), or None when their footprints can't tell
/// (side by side, one left-front and the other right-back).
pub fn footprint_order(a: &Obj, b: &Obj) -> Option<Ordering> {
    let x_overlap = a.x0 <= b.x1 && b.x0 <= a.x1;
    let y_overlap = a.y0 <= b.y1 && b.y0 <= a.y1;
    // Behind along x or y, where they face each other.
    if (a.x1 < b.x0 && y_overlap) || (a.y1 < b.y0 && x_overlap) {
        return Some(Ordering::Less);
    }
    if (b.x1 < a.x0 && y_overlap) || (b.y1 < a.y0 && x_overlap) {
        return Some(Ordering::Greater);
    }
    // Diagonal neighbours: behind on both axes.
    if a.x1 < b.x0 && a.y1 < b.y0 {
        return Some(Ordering::Less);
    }
    if b.x1 < a.x0 && b.y1 < a.y0 {
        return Some(Ordering::Greater);
    }
    // Side by side: they meet at most at a corner, and which one covers the other depends on how their art reaches
    // past their tiles.
    None
}

/// When one object stands on the room floor with nothing stacked on its tiles and the other is stacked, and the
/// footprints put the one on the floor in front: the order (Less = `a` first). None otherwise. A floor object a stack is
/// built on (`base`) keeps the client's order: builders hide such helpers (plants under gold bars) in their stacks.
fn floor_object_in_front(a: &Obj, b: &Obj, a_base: bool, b_base: bool) -> Option<Ordering> {
    if a.on_floor == b.on_floor || (a.on_floor && a_base) || (b.on_floor && b_base) {
        return None;
    }
    let ord = footprint_order(a, b)?;
    let floor_in_front = if a.on_floor { ord == Ordering::Greater } else { ord == Ordering::Less };
    floor_in_front.then_some(ord)
}

/// Both standing on the room floor, at the same height.
fn level(a: &Obj, b: &Obj) -> bool {
    a.on_floor && b.on_floor && (a.h - b.h).abs() < SAME_LEVEL
}

/// For each object: whether stacked furni (not on the floor) stands on one of its tiles.
fn stack_bases(objs: &[Obj]) -> Vec<bool> {
    let mut stacked: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
    for o in objs.iter().filter(|o| !o.on_floor && o.kind == Kind::Furni) {
        for x in o.x0..=o.x1.min(o.x0 + 16) {
            for y in o.y0..=o.y1.min(o.y0 + 16) {
                stacked.insert((x, y));
            }
        }
    }
    objs.iter()
        .map(|o| o.on_floor && (o.x0..=o.x1.min(o.x0 + 16)).any(|x| (o.y0..=o.y1.min(o.y0 + 16)).any(|y| stacked.contains(&(x, y)))))
        .collect()
}

/// Whether a furni layer is a canopy, reaching over the tiles in front of its furni: its zshift puts it in front of the
/// furni's own frontmost tile, it hangs in the air (`bottom` = its lowest pixel below the origin tile's middle), and it
/// is wider than the furni's tiles. Of the hotel's furni only the parasols are (rare_parasol, ads_calip_parasol*,
/// tiki_parasol, open); a lamp or a gate's arch is as narrow as its tiles, and the end of a bed stands on the floor.
fn is_canopy(zshift: i32, w: i32, l: i32, width: i32, bottom: i32, tile: i32) -> bool {
    zshift >= 1000 * (w + l - 1) && bottom <= -tile / 4 && width * 16 > tile * (w + l) * 9
}

/// The order of a canopy and a sprite of something else on the floor in front of the canopy's furni (Less = the canopy
/// first): over all that is set to a tile it reaches (a Habbo however high the seat, a chair with its arms), under
/// what is set to a tile further in front.
fn canopy_order(canopy: &Spr, other: &Spr) -> Ordering {
    if other.set - other.rest - canopy.set < NEXT_TILE { Ordering::Greater } else { Ordering::Less }
}

/// Whether furni layer `f` belongs in front of the Habbo sprite `u` resting on that furni, by the depths they were set
/// to: on raised seats only (plain ones have cushions set 1 above the Habbo: sofa_polyfon).
fn in_front_of_sitter(f: &Spr, u: &Spr) -> bool {
    u.rest >= RAISED_SEAT && f.set >= u.set
}

fn overlaps(a: &IntRect, b: &IntRect) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// The draw order of the objects' sprites: (channel, sort key) for each, keys built from their own depth values.
pub fn order(objs: &[Obj], sprs: &[Spr]) -> Vec<(usize, i64)> {
    let n = sprs.len();
    // Floor layers first, as the client has them.
    let mut floor: Vec<usize> = (0..n).filter(|&i| sprs[i].floor).collect();
    floor.sort_by_key(|&i| (sprs[i].z, sprs[i].oz, sprs[i].channel));
    let rest: Vec<usize> = (0..n).filter(|&i| !sprs[i].floor).collect();

    // Constraints between overlapping sprites of different objects, and each object's own layer order.
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    let mut add = |from: usize, to: usize, succ: &mut Vec<Vec<usize>>, indeg: &mut Vec<usize>| {
        succ[from].push(to);
        indeg[to] += 1;
    };
    // The client's order: depth, then channel. In 32 px rooms a tie goes by height first (`oz`, the depth the client
    // gives at 64 px): there the channel depends on the rooms visited before, and it would contradict the stacks'
    // order (Ss'S Gold Lounge: an espresso machine's huge, nearly empty 32 px picture ties with the gold bar column
    // beside it, and the cycle that made put the column back in channel order).
    let by_z = |i: usize, j: usize| (sprs[i].z, sprs[i].oz, sprs[i].channel).cmp(&(sprs[j].z, sprs[j].oz, sprs[j].channel));
    // Objects sharing a tile: by the depth with height (`oz`; the client's own in 64 px rooms).
    let by_stack = |i: usize, j: usize| (sprs[i].oz, sprs[i].z, sprs[i].channel).cmp(&(sprs[j].oz, sprs[j].z, sprs[j].channel));
    let base = stack_bases(objs);

    let mut per_obj: HashMap<usize, Vec<usize>> = HashMap::new();
    for &i in &rest {
        per_obj.entry(sprs[i].obj).or_default().push(i);
    }
    for list in per_obj.values_mut() {
        list.sort_by(|&a, &b| by_z(a, b));
        for w in list.windows(2) {
            add(w[0], w[1], &mut succ, &mut indeg);
        }
    }
    // Canopies, with whatever their furni draws over them (a knob, its light).
    let mut canopy = vec![false; n];
    let mut has_canopy = vec![false; objs.len()];
    for list in per_obj.values() {
        let mut above = false;
        for &i in list {
            above |= sprs[i].canopy;
            canopy[i] = above;
        }
        has_canopy[sprs[list[0]].obj] = above;
    }
    // Each object's frontmost layer as the client draws it (effects left out), for objects side by side.
    let mut front: Vec<Option<(i32, usize)>> = vec![None; objs.len()];
    for &i in &rest {
        let s = &sprs[i];
        if !s.effect && front[s.obj].map_or(true, |f| (s.z, s.channel) > f) {
            front[s.obj] = Some((s.z, s.channel));
        }
    }

    // Sweep by left edge so only horizontally overlapping sprites are compared.
    let mut by_left = rest.clone();
    by_left.sort_by_key(|&i| sprs[i].rect.left);
    for (k, &i) in by_left.iter().enumerate() {
        for &j in &by_left[k + 1..] {
            if sprs[j].rect.left >= sprs[i].rect.right {
                break;
            }
            let (a, b) = (&sprs[i], &sprs[j]);
            if a.obj == b.obj || !overlaps(&a.rect, &b.rect) {
                continue;
            }
            let (oa, ob) = (&objs[a.obj], &objs[b.obj]);
            let ord = if oa.shares_tiles(ob) {
                // Sharing tiles: as the client ordered them, with height (`oz`). Sitting depends on it, and so do
                // stacked builds (builders hide helper furni inside their stacks). In 32 px rooms the client leaves
                // height out and a stack's layers tie on the sprite channel: there the height decides first.
                match (oa.kind, ob.kind) {
                    _ if (oa.h - ob.h).abs() >= SAME_LEVEL => by_stack(i, j),
                    (Kind::Furni, Kind::User) if in_front_of_sitter(a, b) => Ordering::Greater,
                    (Kind::User, Kind::Furni) if in_front_of_sitter(b, a) => Ordering::Less,
                    _ => by_stack(i, j),
                }
            } else if canopy[i] && !has_canopy[b.obj] && level(oa, ob) && footprint_order(oa, ob) == Some(Ordering::Less) {
                canopy_order(a, b)
            } else if canopy[j] && !has_canopy[a.obj] && level(oa, ob) && footprint_order(ob, oa) == Some(Ordering::Less) {
                canopy_order(b, a).reverse()
            } else if level(oa, ob) && !a.effect && !b.effect {
                match (footprint_order(oa, ob), front[a.obj], front[b.obj]) {
                    (Some(o), _, _) => o,
                    (None, Some(fa), Some(fb)) => fa.cmp(&fb),
                    _ => by_z(i, j),
                }
            } else if a.z == b.z && !a.effect && !b.effect {
                // The same depth: the client has no order between them, only the sprite channel (load order) decides.
                // It adds 1000 per height unit, so furni stacked h high on a tile h diagonals behind get the depth of
                // the floor furni in front of them (Keglet Hvidt: a wall cabinet at 2 on (3,3) and the chimney of the
                // fireplace on (4,4)). The footprints decide that tie; side by side (they can't), the height does
                // in 32 px rooms (`by_z`), then the channel.
                footprint_order(oa, ob).unwrap_or_else(|| by_z(i, j))
            } else if let Some(o) = floor_object_in_front(oa, ob, base[a.obj], base[b.obj]).filter(|_| !a.effect && !b.effect) {
                // Standing on the floor in front of stacked furni: in front of it, though the client's 1000 per height
                // unit puts the stack over it (Hytten: stone walls stacked at 1 and 2 on (6,6) over the coffee machine
                // on (6,7)). The other way round (stacked furni in front), and floor furni a stack stands on, stay the
                // client's: helpers hidden in stacks.
                o
            } else {
                // Stacked furni, different heights and light/shadow effects: the client's depth decides, so stacked
                // builds look as they were built (builders hide helper furni in them against the client's order).
                by_z(i, j)
            };
            match ord {
                Ordering::Less => add(i, j, &mut succ, &mut indeg),
                Ordering::Greater => add(j, i, &mut succ, &mut indeg),
                Ordering::Equal => {}
            }
        }
    }

    // Sprites caught in a cycle of constraints (one strongly connected component) keep the client's order among
    // themselves; every other constraint holds. Components go in topological order, the client's depth deciding
    // among those that are free.
    let (comp, ncomp) = strongly_connected(n, &succ, &rest);
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); ncomp];
    for &i in &rest {
        members[comp[i]].push(i);
    }
    for m in members.iter_mut() {
        m.sort_by(|&a, &b| by_z(a, b));
    }
    let mut comp_indeg = vec![0usize; ncomp];
    let mut comp_succ: Vec<Vec<usize>> = vec![Vec::new(); ncomp];
    for &i in &rest {
        for &t in &succ[i] {
            let (a, b) = (comp[i], comp[t]);
            if a != b {
                comp_succ[a].push(b);
                comp_indeg[b] += 1;
            }
        }
    }
    let first = |c: usize| (sprs[members[c][0]].z, sprs[members[c][0]].channel, c);
    let mut heap: BinaryHeap<Reverse<(i32, usize, usize)>> = (0..ncomp).filter(|&c| comp_indeg[c] == 0).map(|c| Reverse(first(c))).collect();
    let mut sorted: Vec<usize> = Vec::with_capacity(rest.len());
    while let Some(Reverse((_, _, c))) = heap.pop() {
        sorted.extend_from_slice(&members[c]);
        for &t in &comp_succ[c] {
            comp_indeg[t] -= 1;
            if comp_indeg[t] == 0 {
                heap.push(Reverse(first(t)));
            }
        }
    }
    let _ = indeg;

    // Their own depth values, ascending, in the new order.
    let mut pool: Vec<i32> = sprs.iter().map(|s| s.z).collect();
    pool.sort();
    floor
        .iter()
        .chain(sorted.iter())
        .enumerate()
        .map(|(rank, &i)| (sprs[i].channel, pool[rank] as i64 * KEY_SCALE + rank as i64 * 32 + ATTACH_SLOT))
        .collect()
}

/// Strongly connected components of the constraint graph (Tarjan, without recursion): the component of each node
/// in `nodes`, and how many there are.
fn strongly_connected(n: usize, succ: &[Vec<usize>], nodes: &[usize]) -> (Vec<usize>, usize) {
    const NONE: usize = usize::MAX;
    let mut index = vec![NONE; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut comp = vec![NONE; n];
    let (mut next, mut count) = (0usize, 0usize);
    for &start in nodes {
        if index[start] != NONE {
            continue;
        }
        index[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        on_stack[start] = true;
        let mut work: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some(top) = work.len().checked_sub(1) {
            let (v, pos) = work[top];
            if pos < succ[v].len() {
                work[top].1 += 1;
                let w = succ[v][pos];
                if index[w] == NONE {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                work.pop();
                if let Some(&(u, _)) = work.last() {
                    low[u] = low[u].min(low[v]);
                }
                if low[v] == index[v] {
                    while let Some(w) = stack.pop() {
                        on_stack[w] = false;
                        comp[w] = count;
                        if w == v {
                            break;
                        }
                    }
                    count += 1;
                }
            }
        }
    }
    (comp, count)
}

// --- reading the room from the client ------------------------------------------------------------------------------

#[derive(Default)]
struct Found {
    component: Option<u32>,
    geometry: Option<u32>,
    /// Frames to wait before looking for the instances again when they aren't there (not in a room yet).
    retry_in: u32,
}

thread_local! {
    static FOUND: RefCell<Found> = RefCell::new(Found::default());
}

fn script_name<'a>(player: &'a DirPlayer, inst: &ScriptInstance) -> Option<&'a str> {
    player.movie.cast_manager.find_member_by_ref(&inst.script).map(|m| m.name.as_str())
}

fn instance_named(player: &DirPlayer, id: Option<u32>, name: &str) -> Option<u32> {
    if let Some(id) = id {
        if let Some(entry) = player.allocator.script_instances.get(id as usize) {
            if script_name(player, &entry.script_instance) == Some(name) {
                return Some(id);
            }
        }
    }
    None
}

pub(crate) fn find_instances(player: &DirPlayer) -> Option<(u32, u32)> {
    FOUND.with(|f| {
        let mut f = f.borrow_mut();
        let c = instance_named(player, f.component, "Room Component Class");
        let g = instance_named(player, f.geometry, "Room Geometry Class");
        if let (Some(c), Some(g)) = (c, g) {
            return Some((c, g));
        }
        if f.retry_in > 0 {
            f.retry_in -= 1;
            return None;
        }
        let (mut c, mut g) = (c, g);
        for (id, entry) in player.allocator.script_instances.iter() {
            match script_name(player, &entry.script_instance) {
                Some("Room Component Class") if c.is_none() => c = Some(id as u32),
                Some("Room Geometry Class") if g.is_none() => g = Some(id as u32),
                _ => {}
            }
        }
        f.component = c;
        f.geometry = g;
        if c.is_none() || g.is_none() {
            f.retry_in = 30;
        }
        Some((c?, g?))
    })
}

/// A property of an instance or its ancestors.
pub(crate) fn prop<'a>(player: &'a DirPlayer, inst: &'a ScriptInstance, name: &str) -> Option<&'a Datum> {
    let sym = Symbol::from_str(name);
    let mut cur = inst;
    loop {
        if let Some(r) = cur.properties.get(&sym) {
            return Some(player.allocator.get_datum(r));
        }
        let anc: &ScriptInstanceRef = cur.ancestor.as_ref()?;
        cur = player.allocator.get_script_instance_opt(anc)?;
    }
}

fn num(d: Option<&Datum>) -> Option<f64> {
    match d? {
        Datum::Int(i) => Some(*i as f64),
        Datum::Float(f) => Some(*f),
        _ => None,
    }
}

pub(crate) fn list<'a>(player: &'a DirPlayer, d: Option<&'a Datum>) -> Vec<&'a Datum> {
    match d {
        Some(Datum::List(_, items, _)) => items.iter().map(|r| player.allocator.get_datum(r)).collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn instances<'a>(player: &'a DirPlayer, d: Option<&'a Datum>) -> Vec<&'a ScriptInstance> {
    let values: Vec<&Datum> = match d {
        Some(Datum::PropList(pairs, _)) => pairs.iter().map(|(_, v)| player.allocator.get_datum(v)).collect(),
        Some(Datum::List(_, items, _)) => items.iter().map(|r| player.allocator.get_datum(r)).collect(),
        _ => Vec::new(),
    };
    values
        .into_iter()
        .filter_map(|v| match v {
            Datum::ScriptInstanceRef(r) => player.allocator.get_script_instance_opt(r),
            _ => None,
        })
        .collect()
}

/// The box a sprite is drawn in. Habbo mirrors furni (directions 4 and 6) with rotation 180 and skew 180;
/// `get_concrete_sprite_rect` is the box before that, so the drawn one is that box turned around the loc (as
/// `score::get_sprite_bounds_in_context` does for Lingo's `sprite.rect`).
fn drawn_rect(player: &DirPlayer, sprite: &Sprite) -> IntRect {
    let rect = get_concrete_sprite_rect(player, sprite);
    let has_rotation = sprite.rotation.abs() > 0.1;
    let has_skew_flip = sprite.has_skew_flip();
    if !has_rotation && !has_skew_flip {
        return rect;
    }
    let (cx, cy) = (sprite.loc_h as f64, sprite.loc_v as f64);
    let (sin_t, cos_t) = (sprite.rotation * std::f64::consts::PI / 180.0).sin_cos();
    let (mut l, mut t, mut r, mut b) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in [
        (rect.left as f64, rect.top as f64),
        (rect.right as f64, rect.top as f64),
        (rect.left as f64, rect.bottom as f64),
        (rect.right as f64, rect.bottom as f64),
    ] {
        let dx = x - cx;
        let dy = if has_skew_flip { cy - y } else { y - cy };
        let (px, py) = (cx + dx * cos_t - dy * sin_t, cy + dx * sin_t + dy * cos_t);
        l = l.min(px);
        t = t.min(py);
        r = r.max(px);
        b = b.max(py);
    }
    IntRect { left: l.round() as i32, top: t.round() as i32, right: r.round() as i32, bottom: b.round() as i32 }
}

pub(crate) fn sprite_ref(d: Option<&Datum>) -> Option<usize> {
    match d? {
        Datum::SpriteRef(n) if *n > 0 => Some(*n as usize),
        _ => None,
    }
}

/// The room's objects and their visible sprites, or None outside guest rooms.
fn collect(player: &DirPlayer) -> Option<(Vec<Obj>, Vec<Spr>)> {
    let (component_id, geometry_id) = find_instances(player)?;
    let component = &player.allocator.script_instances.get(component_id as usize)?.script_instance;
    let geometry = &player.allocator.script_instances.get(geometry_id as usize)?.script_instance;
    match prop(player, component, "pRoomId") {
        Some(Datum::String(s)) if s == "private" => {}
        _ => return None,
    }
    let z_offset = num(prop(player, geometry, "pZOffset")).unwrap_or(0.0);
    // A room drawn at 32 px: the client leaves height out of every depth (Active Object Class, Human Class and Pet
    // Class: pCorrectLocZ = 0), so the layers of a stack on one tile tie and the sprite channel decides. The client
    // takes channels from the front of its free list and gives them back at the end (Sprite Manager Class), so after
    // a few rooms that order is anyone's guess: Gården's Skovtur's rough fence stones at 1 were drawn over the
    // building stones stacked on them. Objects that share a tile are ordered with the depth the client gives them in
    // 64 px rooms; between tiles the client's flat depth stays (with height, stones stacked 5 high on a tile would be
    // drawn over a door five tiles in front of them).
    let small = num(prop(player, geometry, "pXFactor")).is_some_and(|f| f == 32.0);
    let heights: Vec<Vec<f64>> = list(player, prop(player, geometry, "pHeightMap"))
        .into_iter()
        .map(|row| list(player, Some(row)).into_iter().map(|h| num(Some(h)).unwrap_or(0.0)).collect())
        .collect();
    let floor_at = |x: i32, y: i32| -> f64 {
        heights.get(y.max(0) as usize).and_then(|row| row.get(x.max(0) as usize)).copied().filter(|h| *h < 1000.0).unwrap_or(0.0)
    };

    let mut objs = Vec::new();
    let mut sprs = Vec::new();
    let tile = if small { 32 } else { 64 };
    // `less`: what the client takes off the depth the sprite was set to; `size`: a furni's tiles.
    let mut push_sprite = |player: &DirPlayer, channel: usize, obj: usize, base: Option<f64>, lift: i32, less: i32, rest: i32, size: (i32, i32), sprs: &mut Vec<Spr>| {
        let Some(sprite) = player.movie.score.get_sprite(channel as i16) else { return };
        if !sprite.visible || sprite.member.is_none() {
            return;
        }
        let rect = drawn_rect(player, sprite);
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let floor = base.is_some_and(|b| (sprite.loc_z as f64 - b) < FLOOR_OFFSET as f64);
        // Huge sprites (a furni drawn over the whole room, mostly transparent) would be tied to every other sprite:
        // they keep the client's order too.
        let huge = rect.right - rect.left > HUGE_SPRITE || rect.bottom - rect.top > HUGE_SPRITE;
        let effect = base.is_some() && (EFFECT_INKS.contains(&sprite.ink) || sprite.blend < EFFECT_BLEND_BELOW || huge);
        let oz = sprite.loc_z.saturating_add(lift);
        let set = oz.saturating_add(less);
        let canopy = !effect
            && base.is_some_and(|b| {
                let zshift = (sprite.loc_z.saturating_add(less) as f64 - b).round() as i32;
                is_canopy(zshift, size.0, size.1, rect.right - rect.left, rect.bottom - sprite.loc_v, tile)
            });
        sprs.push(Spr { channel, obj, z: sprite.loc_z, oz, rect, floor, effect, set, rest, canopy });
    };

    for furni in instances(player, prop(player, component, "pActiveObjList")) {
        let (Some(x), Some(y)) = (num(prop(player, furni, "pLocX")), num(prop(player, furni, "pLocY"))) else { continue };
        let h = num(prop(player, furni, "pLocH")).unwrap_or(0.0);
        let dims: Vec<i32> = list(player, prop(player, furni, "pDimensions")).into_iter().filter_map(|d| num(Some(d))).map(|v| v as i32).collect();
        let dir = list(player, prop(player, furni, "pDirection")).first().and_then(|d| num(Some(d))).unwrap_or(0.0) as i32;
        let (len, wid) = (dims.first().copied().unwrap_or(1).max(1), dims.get(1).copied().unwrap_or(1).max(1));
        let (w, l) = if dir.rem_euclid(4) == 0 { (len, wid) } else { (wid, len) };
        let (x, y) = (x.round() as i32, y.round() as i32);
        let corrected = matches!(prop(player, furni, "pCorrectLocZ"), Some(Datum::Int(1)));
        let base = 1000.0 * (x + y + 1) as f64 + z_offset + if corrected { h * 1000.0 } else { 0.0 };
        let index = objs.len();
        let on_floor = (h - floor_at(x, y)).abs() < SAME_LEVEL;
        objs.push(Obj { kind: Kind::Furni, x0: x, x1: x + w - 1, y0: y, y1: y + l - 1, h, on_floor });
        let lift = if small && !corrected { (h * 1000.0).round() as i32 } else { 0 };
        for (i, d) in list(player, prop(player, furni, "pSprList")).into_iter().enumerate() {
            if let Some(ch) = sprite_ref(Some(d)) {
                // Active Object Class: zshift - 5 + the layer's number, - 1.
                push_sprite(player, ch, index, Some(base), lift, 6 - i as i32, 0, (w, l), &mut sprs);
            }
        }
    }
    for user in instances(player, prop(player, component, "pUserObjList")) {
        // In the door the client puts avatars at the wall's depth (pBaseLocZ): leave them there.
        if num(prop(player, user, "pBaseLocZ")).is_some_and(|z| z != 0.0) {
            continue;
        }
        let (Some(x), Some(y)) = (num(prop(player, user, "pLocX")), num(prop(player, user, "pLocY"))) else { continue };
        let h = num(prop(player, user, "pLocH")).unwrap_or(0.0);
        let (x, y) = (x.round() as i32, y.round() as i32);
        let index = objs.len();
        let on_floor = (h - floor_at(x, y)).abs() < SAME_LEVEL;
        objs.push(Obj { kind: Kind::User, x0: x, x1: x, y0: y, y1: y, h, on_floor });
        let corrected = matches!(prop(player, user, "pCorrectLocZ"), Some(Datum::Int(1)));
        let resting = num(prop(player, user, "pRestingHeight")).unwrap_or(0.0);
        let lift = if small && !corrected { ((h + resting) * 1000.0).round() as i32 } else { 0 };
        // Only Habbos (pBaseLocZ is theirs): a pet's resting height counts from elsewhere, and it sits on the floor.
        let rest = if prop(player, user, "pBaseLocZ").is_some() { (resting * 1000.0).round() as i32 } else { 0 };
        // Human Class: + 2, its matte 1 above and its shadow 3 below that.
        for (name, less) in [("pSprite", -2), ("pMatteSpr", -3), ("pShadowSpr", 1)] {
            if let Some(ch) = sprite_ref(prop(player, user, name)) {
                push_sprite(player, ch, index, None, lift, less, rest, (1, 1), &mut sprs);
            }
        }
    }
    if sprs.is_empty() {
        return None;
    }
    Some((objs, sprs))
}

/// The sprites of the room's wall items (`pItemObjList`) and passive objects (`pPassiveObjList`): they keep their
/// `locZ` and never follow a furni's sprite. A wall item's layer can land right next to a floor furni's: the client
/// gives it the depth of the tile in front of its wall plus its zshift, and Junglen's jungle wall (`lt_jngl_wall`)
/// puts its layer a (a flat backdrop its trees cover) 10000 back, on the diagonal of a fire tower's layer (4 apart).
/// Following the tower, that backdrop was drawn over the trees.
fn fixed_channels(player: &DirPlayer) -> HashSet<usize> {
    let mut fixed = HashSet::new();
    let Some((component_id, _)) = find_instances(player) else { return fixed };
    let Some(entry) = player.allocator.script_instances.get(component_id as usize) else { return fixed };
    let component = &entry.script_instance;
    for name in ["pItemObjList", "pPassiveObjList"] {
        for item in instances(player, prop(player, component, name)) {
            for d in list(player, prop(player, item, "pSprList")) {
                if let Some(ch) = sprite_ref(Some(d)) {
                    fixed.insert(ch);
                }
            }
        }
    }
    fixed
}

/// Sort keys for the room's sprites (and the sprites right next to them), or None to draw by `locZ` alone.
fn compute(player: &DirPlayer) -> Option<HashMap<usize, i64>> {
    let (objs, sprs) = collect(player)?;
    let keys = order(&objs, &sprs);
    let mut map: HashMap<usize, i64> = keys.iter().copied().collect();
    let fixed = fixed_channels(player);
    // Sprites the client keeps next to an object's sprite follow it.
    let mut by_z: Vec<(i32, i64)> = sprs.iter().map(|s| (s.z, map[&s.channel])).collect();
    by_z.sort();
    let (lo, hi) = (by_z.first()?.0 - ATTACH_RANGE, by_z.last()?.0 + ATTACH_RANGE);
    for channel in player.movie.score.channels.iter() {
        let n = channel.number;
        if n == 0 || map.contains_key(&n) || fixed.contains(&n) || !channel.sprite.visible || channel.sprite.member.is_none() {
            continue;
        }
        let z = channel.sprite.loc_z;
        if z < lo || z > hi {
            continue;
        }
        let at = by_z.partition_point(|(sz, _)| *sz < z - ATTACH_RANGE);
        let near = by_z[at..].iter().take_while(|(sz, _)| *sz <= z + ATTACH_RANGE).min_by_key(|(sz, _)| (sz - z).abs());
        if let Some((sz, key)) = near {
            map.insert(n, key + (z - sz) as i64);
        }
    }
    Some(map)
}

/// Before drawing: work out the room order (when switched on) and hand it to the score's sort.
pub fn refresh(player: &DirPlayer) {
    let on = matches!(player.external_params.get("habbo_room_depth").map(|s| s.as_str()), Some("1") | Some("true"));
    let next = if on { compute(player).map(Rc::new) } else { None };
    let score = &player.movie.score;
    let same = match (&*score.habbo_depth.borrow(), &next) {
        (None, None) => true,
        (Some(a), Some(b)) => **a == **b,
        _ => false,
    };
    if !same {
        *score.habbo_depth.borrow_mut() = next;
        score.habbo_depth_version.set(score.habbo_depth_version.get().wrapping_add(1));
    }
}

/// Sort key of a channel: the room order's when it has one, else its `locZ`.
#[inline]
pub fn key(keys: &HashMap<usize, i64>, channel: usize, loc_z: i32) -> i64 {
    keys.get(&channel).copied().unwrap_or(loc_z as i64 * KEY_SCALE + ATTACH_SLOT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn furni(x: i32, y: i32, w: i32, l: i32) -> Obj {
        Obj { kind: Kind::Furni, x0: x, x1: x + w - 1, y0: y, y1: y + l - 1, h: 0.0, on_floor: true }
    }
    fn user(x: i32, y: i32) -> Obj {
        Obj { kind: Kind::User, x0: x, x1: x, y0: y, y1: y, h: 0.0, on_floor: true }
    }
    fn spr(channel: usize, obj: usize, z: i32) -> Spr {
        Spr { channel, obj, z, oz: z, rect: IntRect { left: 0, top: 0, right: 100, bottom: 100 }, floor: false, effect: false, set: z, rest: 0, canopy: false }
    }
    /// Channels in draw order.
    fn drawn(objs: &[Obj], sprs: &[Spr]) -> Vec<usize> {
        let mut keys = order(objs, sprs);
        keys.sort_by_key(|&(c, k)| (k, c));
        keys.into_iter().map(|(c, _)| c).collect()
    }
    fn before(order: &[usize], a: usize, b: usize) -> bool {
        order.iter().position(|&c| c == a) < order.iter().position(|&c| c == b)
    }
    /// The client's depth: 1000 per diagonal from the origin tile, plus an offset.
    fn z(x: i32, y: i32, off: i32) -> i32 {
        1000 * (x + y + 1) - 20_000_000 + off
    }

    #[test]
    fn chair_behind_the_second_tile_of_a_shelf() {
        // Biblioteket: sofachair_silo at (9,14) and shelves_silo (2x1 along x) at (8,15), same diagonal 23. The
        // chair's arm (+29) was over the shelf (-6, -5), its seat (-35) under it.
        let objs = [furni(9, 14, 1, 1), furni(8, 15, 2, 1)];
        let sprs = [spr(1, 0, z(9, 14, 29)), spr(2, 0, z(9, 14, -35)), spr(3, 1, z(8, 15, -6)), spr(4, 1, z(8, 15, -5))];
        let o = drawn(&objs, &sprs);
        for chair in [1, 2] {
            for shelf in [3, 4] {
                assert!(before(&o, chair, shelf), "{o:?}");
            }
        }
    }

    #[test]
    fn sofa_front_behind_a_divider_in_front_of_it() {
        // sofa_silo (1x2 along y) at (18,25), layers a/g zshift 1030; divider_silo2 (1x2) at (19,25) in front.
        let objs = [furni(18, 25, 1, 2), furni(19, 25, 1, 2)];
        let sprs = [spr(1, 0, z(18, 25, 1029)), spr(2, 0, z(18, 25, -2)), spr(3, 1, z(19, 25, -1)), spr(4, 1, z(19, 25, 0))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 1, 3) && before(&o, 1, 4) && before(&o, 2, 3), "{o:?}");
    }

    #[test]
    fn side_by_side_on_a_diagonal_do_not_interleave() {
        // divider_silo3 (gate) at (22,22) and sofachair_silo at (21,23): the chair's arm (+29) went over the gate's
        // posts, the gate over the chair's seat (-35). Now one whole object over the other: the gate, whose front layer
        // (+32) the client draws after the chair's (+29).
        let objs = [furni(21, 23, 1, 1), furni(22, 22, 1, 1)];
        let sprs = [spr(1, 0, z(21, 23, 29)), spr(2, 0, z(21, 23, -35)), spr(3, 1, z(22, 22, -1)), spr(4, 1, z(22, 22, 32))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 1, 3) && before(&o, 2, 3) && before(&o, 1, 4), "{o:?}");
    }

    #[test]
    fn side_by_side_the_frontmost_layer_decides() {
        // Gold Lounge: a bear sofa (rclr_sofa, 12,3, along y) beside an Antik sofa (hcsohva, 13,2, along x) meet at a
        // corner. Their layers have the same depths; the client draws the bear sofa's later channels in front, its
        // head over the Antik sofa's arm. That stays, with all of the bear sofa in front.
        let objs = [Obj { kind: Kind::Furni, x0: 12, x1: 12, y0: 3, y1: 4, h: 0.0, on_floor: true }, furni(13, 2, 2, 1)];
        let zs = [-7, 25, 995, 1027];
        let mut sprs = Vec::new();
        for (k, dz) in zs.iter().enumerate() {
            sprs.push(spr(707 + k, 0, z(12, 3, *dz)));
            sprs.push(spr(40 + k, 1, z(13, 2, *dz)));
        }
        let o = drawn(&objs, &sprs);
        for k in 0..4 {
            for m in 0..4 {
                assert!(before(&o, 40 + m, 707 + k), "{o:?}");
            }
        }
    }

    #[test]
    fn sitting_keeps_the_clients_layers() {
        // An avatar (+2) on a chair: behind the arm (+29), in front of the back (-35); on the second seat of a sofa
        // along x (front layer +1029 from the origin) behind that layer.
        let objs = [furni(5, 5, 1, 1), user(5, 5), furni(10, 5, 2, 1), user(11, 5)];
        let sprs = [
            spr(1, 0, z(5, 5, 29)),
            spr(2, 0, z(5, 5, -35)),
            spr(3, 1, z(5, 5, 2)),
            spr(4, 2, z(10, 5, 1029)),
            spr(5, 2, z(10, 5, -1)),
            spr(6, 3, z(11, 5, 2)),
        ];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 2, 3) && before(&o, 3, 1), "{o:?}");
        assert!(before(&o, 5, 6) && before(&o, 6, 4), "{o:?}");
    }

    /// A furni layer as the client draws it: number `i` (from 0), set to `zshift` on tile (x, y).
    fn layer(channel: usize, obj: usize, x: i32, y: i32, i: i32, zshift: i32) -> Spr {
        Spr { set: z(x, y, zshift), ..spr(channel, obj, z(x, y, zshift - 6 + i)) }
    }
    /// A Habbo's sprite on tile (x, y), resting `rest` above a plain chair (64 px rooms: in its depth).
    fn habbo(channel: usize, obj: usize, x: i32, y: i32, rest: i32) -> Spr {
        Spr { set: z(x, y, rest), rest, ..spr(channel, obj, z(x, y, rest + 2)) }
    }

    #[test]
    fn under_a_parasol() {
        // rare_parasol at (4,4): pole (zshift 5), canopy in two layers (1004), 1000 and 1001 as drawn. On the tile in
        // front of it a throne (-50, 30) with a Habbo on it (1002 as drawn): under the canopy, in front of the pole.
        for rest in [0, 200] {
            let objs = [furni(4, 4, 1, 1), furni(5, 4, 1, 1), user(5, 4), user(5, 5), user(4, 5)];
            let mut sprs = vec![
                layer(1, 0, 4, 4, 0, 5),
                Spr { canopy: true, ..layer(2, 0, 4, 4, 2, 1004) },
                Spr { canopy: true, ..layer(3, 0, 4, 4, 3, 1004) },
                layer(4, 1, 5, 4, 0, -50),
                layer(5, 1, 5, 4, 1, 30),
                habbo(6, 2, 5, 4, rest),
                // One more tile in front: over the canopy.
                habbo(7, 3, 5, 5, 0),
                // On the other tile in front, standing.
                habbo(8, 4, 4, 5, 0),
            ];
            let o = drawn(&objs, &sprs);
            for c in [2, 3] {
                assert!(before(&o, 6, c) && before(&o, 4, c) && before(&o, 8, c) && before(&o, c, 7), "{o:?}");
            }
            assert!(before(&o, 1, 4) && before(&o, 1, 6) && before(&o, 4, 6), "{o:?}");
            // The throne's arms: under the canopy too, and as the client has them against the Habbo.
            assert!(before(&o, 5, 2) && before(&o, 6, 5) == (rest == 0), "{o:?}");
            // Folded: nothing hangs over, the Habbos are in front of it.
            sprs[1].canopy = false;
            sprs[2].canopy = false;
            let o = drawn(&objs, &sprs);
            assert!(before(&o, 3, 6) && before(&o, 3, 8), "{o:?}");
        }
    }

    #[test]
    fn what_a_parasol_draws_over_its_canopy_stays_there() {
        // tiki_parasol, lit: its light (ink 33, an effect) is over the canopy, and so over the Habbo under it.
        let objs = [furni(4, 4, 1, 1), user(5, 4)];
        let sprs = [
            layer(1, 0, 4, 4, 0, 0),
            Spr { canopy: true, ..layer(2, 0, 4, 4, 1, 1000) },
            Spr { effect: true, ..layer(3, 0, 4, 4, 3, 1001) },
            habbo(4, 1, 5, 4, 0),
        ];
        assert_eq!(drawn(&objs, &sprs), [1, 4, 2, 3]);
    }

    #[test]
    fn only_a_parasol_is_a_canopy() {
        // zshift, tiles, width, lowest pixel, 64 or 32 px, as measured in the casts.
        assert!(is_canopy(1004, 1, 1, 97, -38, 64) && is_canopy(1004, 1, 1, 48, -16, 32), "rare_parasol, open");
        assert!(is_canopy(1000, 1, 1, 135, -61, 64) && is_canopy(1100, 1, 1, 68, -29, 32), "tiki_parasol");
        assert!(!is_canopy(1004, 1, 1, 20, -14, 64) && !is_canopy(1004, 1, 1, 9, -6, 32), "rare_parasol, folded");
        assert!(!is_canopy(4020, 2, 3, 13, 24, 64), "bed_armas_two");
        assert!(!is_canopy(2000, 2, 1, 72, -67, 64), "greek_gate");
        assert!(!is_canopy(1100, 1, 1, 64, -86, 64) && !is_canopy(1100, 1, 1, 33, -43, 32), "exe_light");
        assert!(!is_canopy(1030, 2, 1, 100, -20, 64), "a sofa's front");
        assert!(!is_canopy(1000, 1, 1, 22, -27, 64), "hc2_barchair");
    }

    #[test]
    fn behind_the_arm_of_a_raised_sofa() {
        // Hytten: xmas11_luxsofa3 (2x1, seats at 1.2), arm (zshift 1200) as drawn 1196, a Habbo on the second seat 1202.
        let objs = [furni(8, 3, 2, 1), user(9, 3), user(8, 3)];
        let sofa = [layer(1, 0, 8, 3, 0, 0), layer(2, 0, 8, 3, 1, 1000), layer(3, 0, 8, 3, 2, 1200)];
        let mut sprs = sofa.to_vec();
        sprs.push(habbo(4, 1, 9, 3, 200));
        sprs.push(habbo(5, 2, 8, 3, 200));
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 2, 4) && before(&o, 4, 3) && before(&o, 1, 5) && before(&o, 5, 2), "{o:?}");
        // A plain sofa's cushion set 1 above the Habbo stays under it (sofa_polyfon: 1001 on the second seat).
        let sprs = [layer(1, 0, 8, 3, 0, 1001), habbo(4, 1, 9, 3, 0)];
        assert_eq!(drawn(&objs, &sprs), [1, 4]);
    }

    #[test]
    fn stacks_on_shared_tiles_keep_the_clients_order() {
        // Two furni on one tile at the same depth, height included (a helper hidden at the height of the furni it
        // hides in): the client's channel order stays.
        let mut bag = furni(11, 6, 1, 1);
        bag.h = 3.2;
        let mut bar = furni(11, 6, 1, 1);
        bar.h = 3.2;
        let objs = [bag, bar];
        let sprs = [spr(140, 0, z(11, 6, -6)), spr(845, 1, z(11, 6, -6))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 140, 845), "{o:?}");
    }

    #[test]
    fn floor_layers_stay_under_everything() {
        let objs = [furni(3, 3, 2, 2), furni(1, 1, 1, 1)];
        let mut carpet = spr(1, 0, z(3, 3, -32001));
        carpet.floor = true;
        let sprs = [carpet, spr(2, 1, z(1, 1, 0))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 1, 2), "{o:?}");
    }

    #[test]
    fn stacks_at_other_heights_keep_the_clients_order() {
        // The Vault: a money bag at height 2.6 on (9,1) behind a rainbow at 1.5 on (9,2). In big rooms the client
        // adds 1000 per height unit, so the bag (behind but higher) is drawn over the rainbow; that stays.
        let mut bag = furni(9, 1, 1, 1);
        bag.h = 2.6;
        bag.on_floor = false;
        let mut rainbow = furni(9, 2, 1, 1);
        rainbow.h = 1.5;
        rainbow.on_floor = false;
        let objs = [bag, rainbow];
        let sprs = [spr(1, 0, z(9, 1, 2600 - 6)), spr(2, 1, z(9, 2, 1500 - 4)), spr(3, 1, z(9, 2, 1500 - 6))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 2, 1) && before(&o, 3, 1), "{o:?}");
    }

    #[test]
    fn a_stacked_cabinet_at_the_same_depth_goes_behind() {
        // Keglet Hvidt (1300): bar_basic at height 2 on a bar desk at (3,3), fireplace_polyfon (1x2 along y) at (4,4).
        // The client gives the cabinet 1000 * 7 + 2000, the fireplace's layer a (the chimney's right half) 1000 * 9:
        // the same depth, and the cabinet's later channel covered half the chimney.
        let fireplace = furni(4, 4, 1, 2);
        let mut cabinet = furni(3, 3, 1, 1);
        cabinet.h = 2.0;
        cabinet.on_floor = false;
        let objs = [fireplace, cabinet];
        let sprs = [spr(465, 0, z(4, 4, 14)), spr(466, 0, z(4, 4, 1015)), spr(467, 0, z(4, 4, 1017)), spr(768, 1, z(3, 3, 2014))];
        assert_eq!(sprs[0].z, sprs[3].z);
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 768, 465) && before(&o, 768, 466) && before(&o, 465, 466), "{o:?}");
    }

    #[test]
    fn a_small_rooms_stack_goes_by_height() {
        // Gården's Skovtur (1385, 32 px): on (17,7) a fence stone at 1 and a building stone at 2 have the same depth
        // (no height at 32 px); the fence stone's later channel drew it over the stone above it. By height it goes
        // first, as the client draws it at 64 px.
        let mut fence = furni(17, 7, 2, 1);
        fence.h = 1.0;
        fence.on_floor = false;
        let mut stone = furni(17, 7, 2, 1);
        stone.h = 2.0;
        stone.on_floor = false;
        let objs = [fence, stone];
        let mut f = spr(491, 0, z(17, 7, -20));
        f.oz = f.z + 1000;
        let mut st = spr(479, 1, z(17, 7, -20));
        st.oz = st.z + 2000;
        let o = drawn(&objs, &[f, st]);
        assert!(before(&o, 491, 479), "{o:?}");
    }

    #[test]
    fn a_small_rooms_side_by_side_tie_goes_by_height() {
        // Ss'S Gold Lounge (2197, 32 px): at the inner corner a bar at 1.4 on (11,2) and a bag at 0.4 on (12,1), same
        // diagonal and the same depth (no height at 32 px), side by side. The bag goes first, by height.
        let mut bar = furni(11, 2, 1, 1);
        bar.h = 1.4;
        bar.on_floor = false;
        let mut bag = furni(12, 1, 1, 1);
        bag.h = 0.4;
        bag.on_floor = false;
        let objs = [bar, bag];
        let mut b1 = spr(200, 0, z(11, 2, -6));
        b1.oz = b1.z + 1400;
        let mut b2 = spr(300, 1, z(12, 1, -6));
        b2.oz = b2.z + 400;
        let o = drawn(&objs, &[b1, b2]);
        assert!(before(&o, 300, 200), "{o:?}");
    }

    #[test]
    fn a_huge_sprite_at_the_same_depth_does_not_reorder_a_small_rooms_stack() {
        // Ss'S Gold Lounge (2197, 32 px): a gold bar column on (1,9) and an espresso machine's huge 32 px picture on
        // (2,8), same depth. By channel the machine fell between the bars at 1.4 (channel 396) and 2.8 (161), against
        // the column's height order: the cycle put the column in channel order. Ties go by height first.
        let mut low = furni(1, 9, 1, 1);
        low.h = 1.4;
        low.on_floor = false;
        let mut high = furni(1, 9, 1, 1);
        high.h = 2.8;
        high.on_floor = false;
        let machine = furni(2, 8, 1, 1);
        let objs = [low, high, machine];
        let mut l = spr(396, 0, z(1, 9, -13));
        l.oz = l.z + 1400;
        let mut hi = spr(161, 1, z(1, 9, -13));
        hi.oz = hi.z + 2800;
        let mut m = spr(286, 2, z(2, 8, -13));
        m.effect = true;
        assert_eq!(l.z, m.z);
        let o = drawn(&objs, &[l, hi, m]);
        assert!(before(&o, 396, 161) && before(&o, 286, 396), "{o:?}");
    }

    #[test]
    fn floor_furni_in_front_of_a_stack_is_drawn_in_front() {
        // Hytten (2400): mocchamaster on the floor at (6,7); country_fnc2 (2x1 along x) stacked at 0, 1 and 2 on (6,6),
        // and a xmas11_elewood block at 2 on (5,7), both behind it. The client adds 1000 per height unit, so the upper
        // stones and the block were drawn over the machine.
        let machine = furni(6, 7, 1, 1);
        let wall = |h: f64| {
            let mut o = furni(6, 6, 2, 1);
            o.h = h;
            o.on_floor = h == 0.0;
            o
        };
        let mut block = furni(5, 7, 1, 1);
        block.h = 2.0;
        block.on_floor = false;
        let objs = [machine, wall(0.0), wall(1.0), wall(2.0), block];
        let sprs = [
            spr(415, 0, z(6, 7, -6)),
            spr(389, 1, z(6, 6, -6)),
            spr(390, 1, z(6, 6, 895)),
            spr(387, 2, z(6, 6, 994)),
            spr(388, 2, z(6, 6, 1895)),
            spr(385, 3, z(6, 6, 1994)),
            spr(386, 3, z(6, 6, 2895)),
            spr(500, 4, z(5, 7, 1994)),
        ];
        let o = drawn(&objs, &sprs);
        for behind in [389, 390, 387, 388, 385, 386, 500] {
            assert!(before(&o, behind, 415), "{o:?}");
        }
        // The stack itself keeps its order.
        assert!(before(&o, 389, 387) && before(&o, 387, 385) && before(&o, 388, 386), "{o:?}");
    }

    #[test]
    fn floor_furni_a_stack_stands_on_keeps_the_clients_order() {
        // » Casino Tripple 6ix Dices » (1231): yuccas on the floor at (8,8), carrying a stack (pineapple, gold bar), in
        // front of a gold bar stacked at 2 on (8,7). The builder hid the yuccas' leaves under the gold: that stays.
        let yucca = furni(8, 8, 1, 1);
        let mut on_yucca = furni(8, 8, 1, 1);
        on_yucca.h = 0.6;
        on_yucca.on_floor = false;
        let mut bar = furni(8, 7, 1, 1);
        bar.h = 2.0;
        bar.on_floor = false;
        let objs = [yucca, on_yucca, bar];
        let sprs = [spr(66, 0, z(8, 8, -6)), spr(858, 1, z(8, 8, 594)), spr(831, 2, z(8, 7, 1994))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 66, 831), "{o:?}");
    }

    #[test]
    fn a_stacked_helper_in_front_of_floor_furni_stays_hidden() {
        // A plant stacked at 3 on (9,5), drawn by the client behind the bars on the floor at (9,4) (its depth is lower):
        // stacked furni in front of floor furni keep the client's order.
        let bars = furni(9, 4, 1, 1);
        let mut plant = furni(9, 5, 1, 1);
        plant.h = 3.0;
        plant.on_floor = false;
        let objs = [bars, plant];
        let sprs = [spr(2, 0, z(9, 4, -6)), spr(1, 1, z(9, 5, -1100))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 1, 2), "{o:?}");
    }

    #[test]
    fn same_depth_side_by_side_keeps_the_channels() {
        // Stacked, the same depth, and side by side (the footprints can't tell): the channel order stays.
        let a = furni(5, 3, 1, 1);
        let mut b = furni(3, 5, 1, 1);
        b.h = 1.0;
        b.on_floor = false;
        let objs = [a, b];
        let sprs = [spr(900, 0, z(5, 3, 0)), spr(100, 1, z(3, 5, 0))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 100, 900), "{o:?}");
    }

    #[test]
    fn a_glow_keeps_the_clients_order() {
        // A lamp's halo (additive) on the same level as a shelf in front of the lamp: the halo stays over the shelf as
        // the client drew it, the lamp's body goes behind the shelf.
        let objs = [furni(9, 13, 1, 1), furni(8, 15, 2, 1)];
        let mut halo = spr(1, 0, z(9, 13, 1100));
        halo.effect = true;
        let sprs = [halo, spr(2, 0, z(9, 13, -6)), spr(3, 1, z(8, 15, -6))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 3, 1) && before(&o, 2, 3), "{o:?}");
    }

    #[test]
    fn stacked_helpers_stay_hidden() {
        // Casino Tripple 6ix Dices: a plant at height 3 hidden behind gold bars at height 3 on the next tile. Both are
        // stacked, so the client's order (bars over the plant) stays even though the plant is in front by footprint.
        let mut plant = furni(9, 5, 1, 1);
        plant.h = 3.0;
        plant.on_floor = false;
        let mut bars = furni(9, 4, 1, 1);
        bars.h = 3.0;
        bars.on_floor = false;
        let objs = [plant, bars];
        let sprs = [spr(1, 0, z(9, 5, -1100)), spr(2, 1, z(9, 4, -6))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 1, 2), "{o:?}");
    }

    #[test]
    fn a_cycle_does_not_move_others() {
        // Three objects whose constraints go round (A behind B by footprint, B and C by height, C and A by height),
        // plus a stack the dragon lamp sits on: the lamp stays after its stand.
        let mut a = furni(1, 1, 1, 1);
        a.h = 1.0;
        let mut b = furni(2, 1, 1, 1);
        b.h = 1.0;
        let c = furni(1, 2, 1, 1);
        let mut stand = furni(9, 5, 1, 1);
        stand.h = 3.4;
        let mut lamp = furni(9, 5, 1, 1);
        lamp.h = 4.0;
        let objs = [a, b, c, stand, lamp];
        let sprs = [spr(1, 0, z(1, 1, 900)), spr(2, 1, z(2, 1, -900)), spr(3, 2, z(1, 2, 0)), spr(4, 3, z(9, 5, -606)), spr(5, 4, z(9, 5, -5))];
        let o = drawn(&objs, &sprs);
        assert!(before(&o, 4, 5), "{o:?}");
        assert_eq!(o.len(), 5);
    }

    #[test]
    fn keys_reuse_the_sprites_own_depths() {
        let objs = [furni(9, 14, 1, 1), furni(8, 15, 2, 1)];
        let sprs = [spr(1, 0, z(9, 14, 29)), spr(3, 1, z(8, 15, -6))];
        let mut zs: Vec<i64> = order(&objs, &sprs).iter().map(|(_, k)| k.div_euclid(KEY_SCALE)).collect();
        zs.sort();
        let mut own: Vec<i64> = sprs.iter().map(|s| s.z as i64).collect();
        own.sort();
        assert_eq!(zs, own);
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// `cargo test --release --lib habbo_depth::bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_busy_room() {
        let mut objs = Vec::new();
        let mut sprs = Vec::new();
        let mut seed = 7u32;
        let mut rnd = |m: i32| {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            ((seed >> 8) % m as u32) as i32
        };
        for i in 0..195 {
            let (x, y) = (rnd(28), rnd(28));
            let user = i >= 170;
            let (w, l) = if user { (1, 1) } else { (1 + rnd(2), 1 + rnd(2)) };
            objs.push(Obj { kind: if user { Kind::User } else { Kind::Furni }, x0: x, x1: x + w - 1, y0: y, y1: y + l - 1, h: 0.0, on_floor: true });
            let (sx, sy) = ((x - y) * 16 + 400, (x + y) * 8 + 40);
            for k in 0..if user { 3 } else { 4 } {
                let z = 1000 * (x + y + 1) + rnd(80) - 40 + k;
                sprs.push(Spr { channel: sprs.len() + 1, obj: i, z, oz: z, rect: IntRect { left: sx - 10, top: sy - 40, right: sx + 30, bottom: sy + 8 }, floor: false, effect: false, set: z, rest: 0, canopy: false });
            }
        }
        let t = std::time::Instant::now();
        let runs = 200;
        for _ in 0..runs {
            std::hint::black_box(order(&objs, &sprs));
        }
        println!("{} sprites: {:.3} ms per order()", sprs.len(), t.elapsed().as_secs_f64() * 1000.0 / runs as f64);
    }
}
