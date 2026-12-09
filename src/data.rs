//! Builds a compact weapon + armor index from the Bungie manifest and the voltron wishlist,
//! and caches it (plus perk icons) under `data/`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

const BUNGIE: &str = "https://www.bungie.net";
const VOLTRON: &str =
    "https://raw.githubusercontent.com/48klocs/dim-wish-list-sources/master/voltron.txt";
const CAT_WEAPON_PERKS: u32 = 4241085061;
const CAT_INTRINSIC: u32 = 3956125808;
const ITEM_TYPE_ARMOR: i32 = 2;
const ITEM_TYPE_WEAPON: i32 = 3;

#[derive(Serialize, Deserialize)]
pub struct Index {
    pub manifest_version: String,
    pub weapons: Vec<Weapon>,
    /// Missing from indexes built before armor support; `load` rebuilds those.
    #[serde(default)]
    pub armor: Vec<Armor>,
    /// perk name -> icon paths (base and enhanced usually share one)
    pub perk_icons: BTreeMap<String, Vec<String>>,
    pub notes: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Weapon {
    pub name: String,
    pub kind: String,
    pub tier: String,
    pub flavor: String,
    pub intrinsic: Vec<String>,
    /// Every perk name that can roll in a perk column, across all versions with this name.
    pub perks: Vec<String>,
    pub rolls: Vec<Roll>,
    pub trash: Vec<Vec<String>>,
}

/// An armor piece. Its stats roll randomly, so only what identifies the tooltip is kept.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Armor {
    pub name: String,
    /// "Helmet", "Gauntlets", "Chest Armor", "Leg Armor", "Hunter Cloak", …
    pub kind: String,
    pub tier: String,
    pub flavor: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Roll {
    pub perks: Vec<String>,
    pub tags: Vec<String>,
    pub note: Option<u32>,
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("d2-roll-overlay")
}

fn get(url: &str) -> Result<Vec<u8>> {
    let mut resp = ureq::get(url).call().with_context(|| format!("GET {url}"))?;
    Ok(resp
        .body_mut()
        .with_config()
        .limit(1 << 30)
        .read_to_vec()?)
}

// ---- manifest types (only the fields we use) ----

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct DisplayProps {
    name: String,
    icon: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ItemDef {
    display_properties: DisplayProps,
    item_type: i32,
    item_type_display_name: String,
    flavor_text: String,
    inventory: Option<Inventory>,
    sockets: Option<Sockets>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Inventory {
    tier_type_name: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Sockets {
    socket_entries: Vec<SocketEntry>,
    socket_categories: Vec<SocketCategory>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SocketEntry {
    single_initial_item_hash: u32,
    reusable_plug_items: Vec<PlugItem>,
    randomized_plug_set_hash: Option<u32>,
    reusable_plug_set_hash: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SocketCategory {
    socket_category_hash: u32,
    socket_indexes: Vec<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct PlugItem {
    plug_item_hash: u32,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct PlugSet {
    reusable_plug_items: Vec<PlugItem>,
}

/// Downloads the manifest tables and the wishlist, builds the index, writes `data/index.json`.
pub fn update() -> Result<Index> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    eprintln!("fetching manifest…");
    let manifest: serde_json::Value = serde_json::from_slice(&get(&format!(
        "{BUNGIE}/Platform/Destiny2/Manifest/"
    ))?)?;
    let resp = &manifest["Response"];
    let version = resp["version"].as_str().unwrap_or_default().to_string();
    let paths = &resp["jsonWorldComponentContentPaths"]["en"];
    let table = |name: &str| -> Result<Vec<u8>> {
        let p = paths[name].as_str().context("missing manifest table")?;
        eprintln!("downloading {name}…");
        get(&format!("{BUNGIE}{p}"))
    };
    let items: HashMap<u32, ItemDef> = serde_json::from_slice(&table("DestinyInventoryItemDefinition")?)?;
    let plugsets: HashMap<u32, PlugSet> = serde_json::from_slice(&table("DestinyPlugSetDefinition")?)?;
    eprintln!("downloading wishlist…");
    let wishlist = String::from_utf8_lossy(&get(VOLTRON)?).into_owned();
    let index = build(version, &items, &plugsets, &wishlist)?;
    std::fs::write(dir.join("index.json"), serde_json::to_vec(&index)?)?;
    eprintln!("indexed {} weapons, {} armor pieces", index.weapons.len(), index.armor.len());
    Ok(index)
}

pub fn load() -> Result<Index> {
    let path = data_dir().join("index.json");
    if !path.exists() {
        return update();
    }
    let index: Index = serde_json::from_slice(&std::fs::read(path)?)?;
    if index.armor.is_empty() {
        eprintln!("index predates armor support, rebuilding…");
        return update();
    }
    Ok(index)
}

fn build(
    version: String,
    items: &HashMap<u32, ItemDef>,
    plugsets: &HashMap<u32, PlugSet>,
    wishlist: &str,
) -> Result<Index> {
    let name_of = |h: u32| items.get(&h).map(|d| d.display_properties.name.as_str()).filter(|n| !n.is_empty());
    let mut perk_icons: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut by_name: BTreeMap<String, Weapon> = BTreeMap::new();
    let mut hash_to_name: HashMap<u32, String> = HashMap::new();
    let mut armor: BTreeMap<String, Armor> = BTreeMap::new();

    for def in items.values() {
        let name = &def.display_properties.name;
        if def.item_type == ITEM_TYPE_ARMOR && !name.is_empty() && !def.item_type_display_name.is_empty() {
            armor.entry(name.clone()).or_insert_with(|| Armor {
                name: name.clone(),
                kind: def.item_type_display_name.clone(),
                tier: def.inventory.as_ref().map(|i| i.tier_type_name.clone()).unwrap_or_default(),
                flavor: def.flavor_text.clone(),
            });
        }
    }

    for (&hash, def) in items {
        if def.item_type != ITEM_TYPE_WEAPON || def.display_properties.name.is_empty() {
            continue;
        }
        let Some(sockets) = &def.sockets else { continue };
        let mut perks = BTreeSet::new();
        let mut intrinsic = BTreeSet::new();
        for cat in &sockets.socket_categories {
            for &i in &cat.socket_indexes {
                let Some(entry) = sockets.socket_entries.get(i) else { continue };
                let mut hashes: Vec<u32> = vec![entry.single_initial_item_hash];
                hashes.extend(entry.reusable_plug_items.iter().map(|p| p.plug_item_hash));
                for set in [entry.randomized_plug_set_hash, entry.reusable_plug_set_hash].into_iter().flatten() {
                    if let Some(ps) = plugsets.get(&set) {
                        hashes.extend(ps.reusable_plug_items.iter().map(|p| p.plug_item_hash));
                    }
                }
                for h in hashes {
                    let Some(plug) = items.get(&h) else { continue };
                    let n = &plug.display_properties.name;
                    if n.is_empty() {
                        continue;
                    }
                    match cat.socket_category_hash {
                        CAT_WEAPON_PERKS => {
                            // Skip trackers/mementos/shaders that live in the perk category.
                            let t = plug.item_type_display_name.to_lowercase();
                            if t.contains("tracker") || t.contains("memento") {
                                continue;
                            }
                            perks.insert(n.clone());
                            if !plug.display_properties.icon.is_empty() {
                                perk_icons.entry(n.clone()).or_default().insert(plug.display_properties.icon.clone());
                            }
                        }
                        CAT_INTRINSIC => {
                            intrinsic.insert(n.clone());
                        }
                        _ => {}
                    }
                }
            }
        }
        if perks.is_empty() {
            continue;
        }
        let name = def.display_properties.name.clone();
        hash_to_name.insert(hash, name.clone());
        let w = by_name.entry(name.clone()).or_insert_with(|| Weapon {
            name,
            kind: def.item_type_display_name.clone(),
            tier: def.inventory.as_ref().map(|i| i.tier_type_name.clone()).unwrap_or_default(),
            flavor: def.flavor_text.clone(),
            intrinsic: vec![],
            perks: vec![],
            rolls: vec![],
            trash: vec![],
        });
        for p in perks {
            if !w.perks.contains(&p) {
                w.perks.push(p);
            }
        }
        for i in intrinsic {
            if !w.intrinsic.contains(&i) {
                w.intrinsic.push(i);
            }
        }
    }
    if by_name.is_empty() {
        bail!("no weapons found in manifest");
    }

    // ---- wishlist ----
    let mut notes: Vec<String> = Vec::new();
    let mut note_ids: HashMap<String, u32> = HashMap::new();
    let mut cur_note: Option<u32> = None;
    let mut cur_tags: Vec<String> = Vec::new();
    // weapon -> perk set -> roll index, for dedup
    let mut seen: HashMap<(String, Vec<String>), usize> = HashMap::new();
    for line in wishlist.lines() {
        let line = line.trim();
        if line.is_empty() {
            cur_note = None;
            cur_tags.clear();
            continue;
        }
        if let Some(n) = line.strip_prefix("//notes:") {
            let (text, tags) = split_tags(n);
            cur_tags = tags;
            cur_note = Some(intern(&mut notes, &mut note_ids, text));
            continue;
        }
        let Some(rest) = line.strip_prefix("dimwishlist:") else { continue };
        let (body, inline) = match rest.split_once("#notes:") {
            Some((b, n)) => (b, Some(n)),
            None => (rest, None),
        };
        let mut item: Option<i64> = None;
        let mut perks: Vec<u32> = vec![];
        for kv in body.split('&') {
            match kv.split_once('=') {
                Some(("item", v)) => item = v.trim().parse().ok(),
                Some(("perks", v)) => perks = v.split(',').filter_map(|p| p.trim().parse().ok()).collect(),
                _ => {}
            }
        }
        let Some(item) = item else { continue };
        if item == -69420 {
            continue;
        }
        let trash = item < 0;
        let Some(wname) = hash_to_name.get(&(item.unsigned_abs() as u32)) else { continue };
        // Keep wishlist order (barrel, mag, trait, trait): ranking weighs the traits.
        let mut names: Vec<String> = Vec::new();
        for n in perks.iter().filter_map(|&h| name_of(h)) {
            if !names.iter().any(|x| x == n) {
                names.push(n.to_string());
            }
        }
        let mut key = names.clone();
        key.sort();
        let (note, tags) = match inline {
            Some(n) => {
                let (text, tags) = split_tags(n);
                (Some(intern(&mut notes, &mut note_ids, text)), tags)
            }
            None => (cur_note, cur_tags.clone()),
        };
        let w = by_name.get_mut(wname).unwrap();
        if trash {
            if !w.trash.contains(&names) {
                w.trash.push(names);
            }
            continue;
        }
        match seen.get(&(wname.clone(), key.clone())) {
            Some(&i) => {
                let r = &mut w.rolls[i];
                for t in tags {
                    if !r.tags.contains(&t) {
                        r.tags.push(t);
                    }
                }
                if r.note.is_none() {
                    r.note = note;
                }
            }
            None => {
                seen.insert((wname.clone(), key), w.rolls.len());
                w.rolls.push(Roll { perks: names, tags, note });
            }
        }
    }

    Ok(Index {
        manifest_version: version,
        weapons: by_name.into_values().collect(),
        armor: armor.into_values().collect(),
        perk_icons: perk_icons.into_iter().map(|(k, v)| (k, v.into_iter().collect())).collect(),
        notes,
    })
}

fn split_tags(s: &str) -> (&str, Vec<String>) {
    match s.rsplit_once("|tags:") {
        Some((text, tags)) => (
            text.trim(),
            tags.split(',').map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect(),
        ),
        None => (s.trim(), vec![]),
    }
}

fn intern(notes: &mut Vec<String>, ids: &mut HashMap<String, u32>, s: &str) -> u32 {
    if let Some(&i) = ids.get(s) {
        return i;
    }
    let i = notes.len() as u32;
    notes.push(s.to_string());
    ids.insert(s.to_string(), i);
    i
}

/// Returns the perk icon as a 96x96-ish luma+alpha image, cached on disk.
pub fn perk_icon(path: &str) -> Result<image::GrayAlphaImage> {
    let dir = data_dir().join("icons");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(path.rsplit('/').next().unwrap_or("icon.png"));
    let bytes = if file.exists() {
        std::fs::read(&file)?
    } else {
        let b = get(&format!("{BUNGIE}{path}"))?;
        std::fs::write(&file, &b)?;
        b
    };
    Ok(image::load_from_memory(&bytes)?.to_luma_alpha8())
}
