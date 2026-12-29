//! Check the streamed dump against restic's independent listing. Keep a
//! fingerprint, never the path string, and retire each folder's date when
//! its last direct child arrives. Siblings need not be consecutive.
use super::{HashMap, INCOMPLETE, Item, Path, Result, SystemTime};
use sha2::{Digest, Sha256};

enum Entry {
    File(u64),
    Parent(u32), // Children listed before the folder itself.
    Folder(u32, Option<SystemTime>),
}

#[derive(Default)]
pub(super) struct Inventory {
    tables: [HashMap<[u8; 16], Entry>; 32],
    count: usize,
    pub(super) excluded: Vec<std::path::PathBuf>,
}

fn key(path: &Path) -> [u8; 16] {
    let bytes = path.as_os_str().as_encoded_bytes();
    // A tar directory can end in a slash that the listing omitted.
    let digest = Sha256::digest(bytes.strip_suffix(b"/").unwrap_or(bytes));
    digest[..16].try_into().unwrap()
}

fn parent(path: &Path) -> Option<&Path> {
    path.parent().filter(|p| !p.as_os_str().is_empty())
}

impl Inventory {
    pub(super) fn skips(&self, path: &Path) -> bool {
        self.excluded.iter().any(|bin| path.starts_with(bin))
    }

    fn table(&mut self, k: [u8; 16]) -> &mut HashMap<[u8; 16], Entry> {
        &mut self.tables[usize::from(k[0]) % 32]
    }

    pub(super) fn len(&self) -> usize {
        self.count
    }

    pub(super) fn add(&mut self, path: &Path, item: Item) -> Result<()> {
        let k = key(path);
        let entry = match (self.table(k).remove(&k), item) {
            (None, Item::File(size)) => Entry::File(size),
            (None, Item::Directory) => Entry::Folder(0, None),
            (Some(Entry::Parent(n)), Item::Directory) => Entry::Folder(n, None),
            _ => return Err(INCOMPLETE),
        };
        self.table(k).insert(k, entry);
        if let Some(dir) = parent(path) {
            let k = key(dir);
            match self.table(k).entry(k).or_insert(Entry::Parent(0)) {
                Entry::Parent(n) | Entry::Folder(n, None) => {
                    *n = n.checked_add(1).ok_or(INCOMPLETE)?
                }
                _ => return Err(INCOMPLETE),
            }
        }
        self.count += 1;
        Ok(())
    }

    pub(super) fn take(&mut self, path: &Path, item: Item, date: SystemTime) -> Result<bool> {
        let k = key(path);
        match (self.table(k).remove(&k), item) {
            (Some(Entry::File(size)), Item::File(actual)) if size == actual => Ok(false),
            (Some(Entry::Folder(0, None)), Item::Directory) => Ok(true),
            (Some(Entry::Folder(n, None)), Item::Directory) => {
                self.table(k).insert(k, Entry::Folder(n, Some(date)));
                Ok(false)
            }
            _ => Err(INCOMPLETE),
        }
    }

    pub(super) fn finish<'a>(&mut self, path: &'a Path) -> Result<Option<(&'a Path, SystemTime)>> {
        let Some(dir) = parent(path) else {
            return Ok(None);
        };
        let k = key(dir);
        let table = self.table(k);
        let Some(Entry::Folder(n, date)) = table.get_mut(&k) else {
            return Err(INCOMPLETE);
        };
        *n = n.checked_sub(1).ok_or(INCOMPLETE)?;
        if *n == 0
            && let Some(date) = *date
        {
            table.remove(&k);
            return Ok(Some((dir, date)));
        }
        Ok(None)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tables.iter().all(HashMap::is_empty)
    }
}

#[cfg(test)]
impl<const N: usize> From<[(std::path::PathBuf, Item); N]> for Inventory {
    fn from(items: [(std::path::PathBuf, Item); N]) -> Self {
        let mut inventory = Self::default();
        for (path, item) in items {
            inventory.add(&path, item).unwrap();
        }
        inventory
    }
}

#[test]
fn interleaved_folders_keep_their_dates_and_reject_duplicate_entries() {
    let mut list = Inventory::default();
    let dir = Path::new("pictures");
    let file = dir.join("photo");
    let date = SystemTime::UNIX_EPOCH;
    list.add(&file, Item::File(3)).unwrap();
    list.add(dir, Item::Directory).unwrap();
    list.add(Path::new("other"), Item::Directory).unwrap();
    assert!(
        !list
            .take(Path::new("pictures/"), Item::Directory, date)
            .unwrap()
    );
    assert!(
        list.take(Path::new("other"), Item::Directory, date)
            .unwrap()
    );
    assert!(!list.take(&file, Item::File(3), date).unwrap());
    assert_eq!(list.finish(&file).unwrap(), Some((dir, date)));
    assert!(list.is_empty());
    assert!(list.take(&file, Item::File(3), date).is_err());
}
