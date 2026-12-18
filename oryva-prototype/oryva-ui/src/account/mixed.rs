//! Catalog order and membership stay authoritative on the server. Only remember
//! where local occurrences fit between catalog items on this device.
use super::{LOCAL_ITEM_PREFIX, UserPlaylistDetails, read_local_entries};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io::{self, Write}, path::Path,
};

#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub(super) struct Placement {
    item: String,
    added: u64,
    after: Option<String>,
}

type Store = BTreeMap<String, BTreeMap<String, Vec<Placement>>>;

pub(crate) struct Move {
    pub(super) catalog: Option<(String, Option<String>)>,
    order: Vec<String>,
}

fn local(id: &str) -> bool { id.starts_with(LOCAL_ITEM_PREFIX) }

pub(super) fn plan(mut order: Vec<String>, from: usize, to: usize) -> Option<Move> {
    if from == to || from >= order.len() || to >= order.len() { return None; }
    let mut seen = HashSet::new();
    if order.iter().any(|id| id.is_empty() || !seen.insert(id)) { return None; }
    let item = order.remove(from);
    let crosses_catalog = order[from.min(to)..from.max(to)].iter().any(|id| !local(id));
    order.insert(to, item);
    let catalog = (!local(&order[to]) && crosses_catalog).then(|| {
        let before = order[to + 1..].iter().find(|id| !local(id)).cloned();
        (order[to].clone(), before)
    });
    Some(Move { catalog, order })
}

fn placements(order: &[String], catalog: &[String], mut locals: HashMap<String, u64>) -> Option<Vec<Placement>> {
    let mut next = catalog.iter();
    let mut after = None;
    let mut result = Vec::new();
    for item in order {
        if local(item) {
            result.push(Placement { item: item.clone(), added: locals.remove(item)?, after: after.clone() });
        } else {
            if next.next() != Some(item) { return None; }
            after = Some(item.clone());
        }
    }
    (next.next().is_none() && locals.is_empty()).then_some(result)
}

// Only sort the rows returned by the account. A stale preference cannot insert
// a missing file, resurrect a removed occurrence or change catalog order.
pub(super) fn apply<T>(rows: &mut [(String, T)], saved: &[Placement]) {
    if saved.is_empty() { return; }
    let mut ranks = HashMap::new();
    for (index, (id, _)) in rows.iter().enumerate() {
        if !local(id) { ranks.insert(id.clone(), (index + 1, 0)); }
    }
    for (i, placement) in saved.iter().enumerate() {
        if !local(&placement.item) { continue; }
        let position = match &placement.after {
            None => 0,
            Some(id) if !local(id) => ranks.get(id).map_or(usize::MAX, |r| r.0),
            _ => continue,
        };
        ranks.insert(placement.item.clone(), (position, i + 1));
    }
    rows.sort_by_key(|(id, _)| ranks.get(id).copied().unwrap_or((usize::MAX, usize::MAX)));
}

fn path() -> io::Result<std::path::PathBuf> {
    crate::desktop::profile_dir().map(|p| p.join("playlist-placement-v1.json"))
        .map_err(|_| io::Error::other("Profile unavailable"))
}

fn read(path: &Path) -> io::Result<Store> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Store::new()),
        Err(e) => Err(e),
    }
}

// Called only under account_lock on the account worker.
fn write(path: &Path, owner: &str, id: &str, saved: Vec<Placement>) -> io::Result<()> {
    if owner.is_empty() || id.is_empty() { return Err(io::ErrorKind::InvalidInput.into()); }
    let mut store = read(path)?;
    if saved.is_empty() {
        if store.get_mut(owner).and_then(|lists| lists.remove(id)).is_none() { return Ok(()); }
    } else {
        store.entry(owner.into()).or_default().insert(id.into(), saved);
    }
    if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
    let temp = path.with_extension(format!("{:016x}.tmp", fastrand::u64(..)));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    { use std::os::unix::fs::OpenOptionsExt; options.mode(0o600); }
    let mut file = options.open(&temp)?;
    let result = (|| {
        file.write_all(&serde_json::to_vec(&store)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() { let _ = fs::remove_file(temp); }
    result
}

pub(super) fn forget(owner: &str, id: &str) -> io::Result<()> {
    write(&path()?, owner, id, vec![])
}

pub(super) fn load(owner: &str, details: &UserPlaylistDetails) -> io::Result<Vec<Placement>> {
    let p = &details.playlist;
    let Ok(entries) = read_local_entries(p.description.as_deref().unwrap_or_default()) else { return Ok(vec![]) };
    if entries.is_empty() || owner.is_empty() { return Ok(vec![]); }
    let mut saved = read(&path()?)?.remove(owner).and_then(|mut lists| lists.remove(&p.id)).unwrap_or_default();
    saved.retain(|row| entries.iter().any(|e| row.item.strip_prefix(LOCAL_ITEM_PREFIX) == Some(e.id.as_str())
        && row.added == e.added_at.to_bits()));
    Ok(saved)
}

pub(super) fn save(owner: &str, id: &str, movement: Move, details: &UserPlaylistDetails) -> Result<(), &'static str> {
    const STALE: &str = "Playlist changed. Reload before reordering.";
    if details.playlist.id != id { return Err(STALE); }
    if !movement.order.iter().any(|id| local(id)) { return Ok(()); }
    let entries = read_local_entries(details.playlist.description.as_deref().unwrap_or_default()).map_err(|_| STALE)?;
    let locals = entries.into_iter().map(|e| (format!("{LOCAL_ITEM_PREFIX}{}", e.id), e.added_at.to_bits())).collect();
    let catalog: Vec<_> = details.items.iter().map(|item| item.id.clone()).collect();
    let saved = placements(&movement.order, &catalog, locals).ok_or(STALE)?;
    path().and_then(|path| write(&path, owner, id, saved))
        .map_err(|_| "Could not save local positions. Reload to check catalog order.")
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: &str = "oryva-local:local:x";
    const Y: &str = "oryva-local:local:y";

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn every_drag_round_trips_through_catalog_and_local_order() {
        let initial = ids(&["a", X, "b", Y, "c"]);
        for from in 0..initial.len() {
            for to in 0..initial.len() {
                if from == to { continue; }
                let movement = plan(initial.clone(), from, to).unwrap();
                let mut catalog = ids(&["a", "b", "c"]);
                if let Some((item, before)) = &movement.catalog {
                    let current = catalog.iter().position(|id| id == item).unwrap();
                    let moved = catalog.remove(current);
                    let destination = before.as_ref().map_or(catalog.len(), |anchor|
                        catalog.iter().position(|id| id == anchor).unwrap());
                    catalog.insert(destination, moved);
                    assert_ne!(catalog, ids(&["a", "b", "c"]));
                }
                let locals = HashMap::from([(X.into(), 1), (Y.into(), 2)]);
                let saved = placements(&movement.order, &catalog, locals).unwrap();
                catalog.extend(ids(&[X, Y]));
                let mut rows: Vec<_> = catalog.into_iter().map(|id| (id, ())).collect();
                apply(&mut rows, &saved);
                let mut expected = initial.clone();
                let item = expected.remove(from);
                expected.insert(to, item);
                assert_eq!(rows.into_iter().map(|r| r.0).collect::<Vec<_>>(), expected);
            }
        }
    }

    #[test]
    fn stale_membership_cannot_create_rows_or_reorder_catalog() {
        let order = ids(&["a", X, "b"]);
        assert!(placements(&order, &ids(&["a", "b"]), HashMap::new()).is_none());
        assert!(placements(&order, &ids(&["b", "a"]), HashMap::from([(X.into(), 1)])).is_none());
        assert!(plan(ids(&["a", X, X]), 1, 0).is_none());
        let saved = placements(&order, &ids(&["a", "b"]), HashMap::from([(X.into(), 1)])).unwrap();
        let mut rows = vec![("b".into(), 1), ("a".into(), 2), (Y.into(), 3)];
        let original = rows.clone();
        apply(&mut rows, &saved);
        assert_eq!(rows, original);
    }

    #[test]
    fn placements_are_scoped_by_backend_owner_and_playlist_and_corruption_is_preserved() {
        let path = std::env::temp_dir().join(format!("oryva-placement-{:016x}.json", fastrand::u64(..)));
        let saved = |item: &str| vec![Placement { item: item.into(), added: 1, after: None }];
        write(&path, "liner:a", "same", saved(X)).unwrap();
        write(&path, "hyprr:a", "same", saved(Y)).unwrap();
        write(&path, "liner:a", "other", saved(Y)).unwrap();
        write(&path, "liner:a", "same", vec![]).unwrap();
        let store = read(&path).unwrap();
        assert!(!store["liner:a"].contains_key("same"));
        assert_eq!(store["liner:a"]["other"], saved(Y));
        assert_eq!(store["hyprr:a"]["same"], saved(Y));
        fs::write(&path, b"broken").unwrap();
        assert!(write(&path, "liner:a", "same", saved(X)).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        fs::remove_file(path).unwrap();
    }
}
