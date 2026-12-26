//! Brings a few files back from the newest copy and looks whether they are
//! still the same, so that a bad backup is found before somebody needs it.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const NONE: &str = "There is no backup to try yet.";
const NOTHING_TRIED: &str = "None of the files in the backup could be compared.";
/// The files come back to memory.
const EACH: u64 = 16 << 20;
const ALL: u64 = 128 << 20;
/// Larger files, such as the disks of virtual machines, are read this far.
const HEAD: u64 = 64 << 20;
const FROM_FOLDERS: usize = 40;
const FROM_APP: usize = 3;

struct Found {
    path: PathBuf,
    /// Below the folder it is from.
    rel: PathBuf,
    size: u64,
}

/// A random few of the files under one source.
#[derive(Default)]
struct Picks {
    small: BTreeMap<[u8; 32], Found>,
    large: BTreeMap<[u8; 32], Found>,
}

impl Picks {
    fn offer(&mut self, seed: &str, path: &str, rel: &Path, size: u64, want: usize) {
        // The smallest hashes of a random seed and the names are a fair draw.
        let hash = Sha256::digest(format!("{seed}{path}")).into();
        let (list, want) = match size {
            0 => return,
            // restic would read these as a pattern.
            _ if path.contains(['*', '?', '[', '\\', '$', '\n']) || path.trim() != path => return,
            1..=EACH => (&mut self.small, want),
            _ => (&mut self.large, 1),
        };
        let (path, rel) = (path.into(), rel.into());
        list.insert(hash, Found { path, rel, size });
        if list.len() > want {
            list.pop_last();
        }
    }
}

/// Where the files of each source are in a copy of `roots`. A Smart folder that
/// was closed or not shared when it was copied is there under another path than
/// the one it has while it is open.
fn places<'a>(sources: &'a [Source], roots: &[PathBuf]) -> Vec<(PathBuf, &'a Source)> {
    let mut places: Vec<_> = sources.iter().map(|s| (s.path.clone(), s)).collect();
    for root in roots {
        if sources.iter().any(|s| root.starts_with(&s.path)) {
            continue;
        }
        let Some(name) = root.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let shared = root.starts_with(storage::POOL_ROOT);
        let mut own = sources.iter().filter(|s| {
            s.smart.as_ref().is_some_and(|f| match shared {
                true => f.name == name,
                false => name.strip_prefix('f') == Some(f.id.as_str()),
            })
        });
        if let (Some(s), None) = (own.next(), own.next()) {
            places.push((root.clone(), s));
        }
    }
    places.sort_by_key(|(path, _)| std::cmp::Reverse(path.as_os_str().len()));
    places
}

fn hash(mut file: File) -> std::io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    loop {
        match file.read(&mut buf)? {
            0 => return Ok(hash.finalize().into()),
            n => hash.update(&buf[..n]),
        }
    }
}

/// Whether the file came back whole and, if the original wasn't changed
/// since, is the same.
fn same(back: &Path, size: u64, root: Option<&Path>, rel: &Path) -> bool {
    let Ok(file) = File::open(back) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if meta.len() != size {
        return false;
    }
    let original = root.and_then(|root| {
        let folder = safe_fs::open_dir(root).ok()?;
        let live = safe_fs::open_file_beneath(&folder, rel).ok()?;
        let now = live.metadata().ok()?;
        let unchanged = now.len() == size && now.modified().ok()? == meta.modified().ok()?;
        unchanged.then_some(live)
    });
    let Some(original) = original else {
        return true;
    };
    match (hash(original), hash(file)) {
        (Ok(a), Ok(b)) => a == b,
        // The original can't be read. That says nothing about the backup.
        (Err(_), Ok(_)) => true,
        _ => false,
    }
}

pub(super) fn run(job: &Job, r: &Request, dir: &Path, sources: &[Source]) -> Result<Value> {
    let mut cmd = repository(&r.plan, dir)?;
    cmd.args([
        "--json",
        "snapshots",
        "--tag",
        TAG,
        "--host",
        &r.plan.series,
    ]);
    let rows: Vec<Value> =
        serde_json::from_slice(&execute(job, cmd, "snapshots", None)?).map_err(|_| FAILED)?;
    let row = rows.last().ok_or(NONE)?;
    let newest = row["id"].as_str().ok_or(NONE)?;
    let roots: Vec<PathBuf> = serde_json::from_value(row["paths"].clone()).map_err(|_| FAILED)?;
    let places = places(sources, &roots);

    let kind = |s: &Source| s.id.split(':').next().unwrap_or_default().to_owned();
    let folder = |s: &Source| matches!(kind(s).as_str(), "share" | "folder" | "smart");
    let folders = sources.iter().filter(|s| folder(s)).count().max(1);
    let mut picks: HashMap<&str, Picks> = HashMap::new();
    // Files that came back bad the last time are looked at again before others.
    let mut again: BTreeMap<&str, Option<(&Source, Found)>> =
        r.again.iter().map(|path| (path.as_str(), None)).collect();
    let (settings, contents) = (format!("/{CONFIG}"), format!("/{}", bring::CONTENTS));
    again.remove(settings.as_str());
    let (mut with_settings, mut any) = (false, false);
    let mut visit = |node: &Value| {
        let (Some(path), Some(size)) = (node["path"].as_str(), node["size"].as_u64()) else {
            return;
        };
        if node["type"] != "file" {
            return;
        }
        with_settings |= path == settings;
        any |= size > 0 && path != settings && path != contents;
        let place = |(root, s): &(PathBuf, _)| Some((*s, Path::new(path).strip_prefix(root).ok()?));
        if let Some((s, rel)) = places.iter().find_map(place) {
            if let Some(found) = again.get_mut(path) {
                let (path, rel) = (path.into(), rel.into());
                *found = Some((s, Found { path, rel, size }));
                return;
            }
            let want = match folder(s) {
                true => FROM_FOLDERS.div_ceil(folders),
                false => FROM_APP,
            };
            picks
                .entry(&s.id)
                .or_default()
                .offer(&job.id, path, rel, size, want);
        }
    };
    let mut list = repository(&r.plan, dir)?;
    list.args(["--json", "ls", newest]);
    execute(job, list, "try", Some(Output::Nodes(&mut visit)))?;

    // One of each comes first, so that nothing is left out for lack of room.
    let mut chosen: Vec<_> = sources
        .iter()
        .filter_map(|s| Some((s, picks.get(s.id.as_str())?)))
        .flat_map(|(s, p)| p.small.values().enumerate().map(move |(i, f)| (i, s, f)))
        .collect();
    chosen.sort_by_key(|(i, ..)| *i);
    let retried = || again.values().flatten();
    let small = retried().filter(|(_, f)| f.size <= EACH);
    chosen.splice(0..0, small.map(|(s, f)| (0, *s, f)));
    let mut room = ALL;
    chosen.retain(|(_, _, f)| match room.checked_sub(f.size) {
        Some(left) => {
            room = left;
            true
        }
        None => false,
    });
    let mut include: Vec<_> = chosen
        .iter()
        .filter_map(|(_, _, f)| f.path.to_str())
        .collect();
    if with_settings {
        include.push(&settings);
    }
    let (names, back) = (dir.join("try-files"), dir.join("try"));
    let mut intact = true;
    if !include.is_empty() {
        std::fs::write(&names, include.join("\n")).map_err(|_| FAILED)?;
        let mut cmd = repository(&r.plan, dir)?;
        cmd.args(["restore", newest, "--exclude-xattr", "*", "--include-file"])
            .arg(&names)
            .arg("--target")
            .arg(&back);
        match execute(job, cmd, "try", None) {
            // Looking at each file says which ones are bad.
            Ok(_) => {}
            Err(FAILED) => intact = false,
            Err(e) => return Err(e),
        }
    }
    let at = |path: &Path| back.join(path.strip_prefix("/").unwrap_or(path));

    // What isn't there to look at has not come back good.
    let gone = again.iter().filter(|(_, found)| found.is_none());
    let mut still: Vec<String> = gone.map(|(path, _)| (*path).to_owned()).collect();
    let mut bad = still.clone();
    let mut files = 0;
    let mut whole: BTreeMap<&str, (String, usize, usize)> = BTreeMap::new();
    let mut note = |s: &'_ Source, f: &Found, good: bool| {
        files += 1;
        if !good {
            bad.push(format!("{}: {}", s.label(), f.rel.display()));
            still.extend(f.path.to_str().map(str::to_owned));
        }
        good
    };
    for (_, s, f) in &chosen {
        job.check()?;
        let root = folder(s).then_some(s.path.as_path());
        let good = note(s, f, same(&at(&f.path), f.size, root, &f.rel));
        let row = whole.entry(&s.id).or_insert_with(|| (kind(s), 0, 0));
        row.1 += usize::from(good);
        row.2 += 1;
    }
    // A few small files say enough about the rest, but not about a machine.
    let large = sources
        .iter()
        .filter_map(|s| Some((s, picks.get(s.id.as_str())?)))
        .filter(|(s, p)| p.small.is_empty() || kind(s) == "vm")
        .flat_map(|(s, p)| p.large.values().map(move |f| (s, f)));
    let retried = retried().filter(|(_, f)| f.size > EACH);
    for (s, f) in retried.map(|(s, f)| (*s, f)).chain(large) {
        let mut cmd = repository(&r.plan, dir)?;
        // Stopped before the end, restic would leave its lock behind.
        cmd.args(["--no-lock", "dump", newest]).arg(&f.path);
        let mut read = 0;
        let end = execute(job, cmd, "try", Some(Output::Head(HEAD, &mut read)));
        if let Err(e @ (UNREACHABLE | KEY | "Cancelled")) = end {
            return Err(e);
        }
        let good = note(s, f, read == f.size.min(HEAD));
        let row = whole.entry(&s.id).or_insert_with(|| (kind(s), 0, 0));
        row.1 += usize::from(good);
        row.2 += 1;
    }
    let settings = with_settings.then(|| {
        let file = std::fs::read(at(Path::new(&settings)));
        file.is_ok_and(|data| data.starts_with(b"ENZSCFG1"))
    });
    if settings == Some(false) {
        bad.push("settings".into());
    }
    let group = |kinds: &[&str], by_file: bool| {
        let rows = whole.values().filter(|r| kinds.contains(&r.0.as_str()));
        let (good, of) = rows.fold((0, 0), |sum, (_, good, of)| match by_file {
            true => (sum.0 + good, sum.1 + of),
            false => (sum.0 + usize::from(good == of), sum.1 + 1),
        });
        (of > 0).then(|| json!({"good":good,"of":of}))
    };
    let count = bad.len();
    if !intact && count == 0 {
        return Err(FAILED);
    }
    if any && files == 0 && count == 0 {
        return Err(NOTHING_TRIED);
    }
    bad.truncate(20);
    Ok(json!({"tried":{
        "folders": group(&["share", "folder", "smart"], true),
        "apps": group(&["app", "custom"], false),
        "vms": group(&["vm"], false),
        "settings": settings,
        "files": files,
        "badCount": count,
        "bad": bad,
        "again": still,
    }}))
}

#[test]
fn a_folder_that_was_closed_when_it_was_copied_is_still_found() {
    let smart = |id: &str, name: &str, path: &str| {
        let folder = json!({"id":id,"name":name,"area":"b","subvolume_id":256,"subvolume_uuid":"c","grants":[]});
        Source {
            id: format!("smart:{id}"),
            path: path.into(),
            published: path
                .starts_with("/run/")
                .then(|| format!("/srv/pools/par/{name}").into()),
            smart: Some(serde_json::from_value(folder).unwrap()),
            ..Source::default()
        }
    };
    let (open, closed) = ("/srv/pools/par/docs", "/run/enzimos-server/pools/1/p2/faa");
    for (now, then) in [(open, closed), (closed, open), (open, open)] {
        let sources = [
            smart("aa", "docs", now),
            smart("bb", "other", "/srv/pools/par/other"),
        ];
        let found = places(&sources, &[then.into()]);
        let (_, source) = found
            .iter()
            .find(|(path, _)| path == Path::new(then))
            .unwrap();
        assert_eq!(source.id, "smart:aa");
        assert_eq!(source.backup_path(), Path::new(open));
        assert_eq!(source.path, Path::new(now));
    }
}
