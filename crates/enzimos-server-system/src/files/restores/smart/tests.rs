use super::*;
use std::fs;

pub(super) fn directory() -> (tempfile::TempDir, OwnedFd) {
    let temp = tempfile::tempdir().unwrap();
    let fd = open_root(temp.path().to_str().unwrap()).unwrap();
    (temp, fd)
}

pub(super) fn begin(path: &str, live: &OwnedFd, snapshot: &OwnedFd, job: &Job) -> Item {
    let mut item = Item::new(path, live, snapshot).unwrap();
    item.tree.log = Some(tempfile::tempfile().unwrap());
    assert!(matches!(
        item.step(live, job).unwrap(),
        Progress::Created(_)
    ));
    item
}

#[test]
fn file_publication_requires_log_sync_and_no_collision() {
    let (source, snapshot) = directory();
    let (dest, live) = directory();
    let data = vec![42; 2 * MAX_PAYLOAD + 3];
    fs::write(source.path().join("video.mp4"), &data).unwrap();
    let job = Job::default();
    let mut item = begin("video.mp4", &live, &snapshot, &job);
    for bytes in [MAX_PAYLOAD, 2 * MAX_PAYLOAD, data.len()] {
        assert!(
            matches!(item.step(&live, &job).unwrap(), Progress::More(ready) if ready == item.ready)
        );
        assert_eq!(job.bytes.load(Relaxed), bytes as u64);
        assert!(!dest.path().join("video.mp4").exists());
    }
    fs::write(dest.path().join("video.mp4"), b"new").unwrap();
    let Progress::Published(path) = item.step(&live, &job).unwrap() else {
        panic!()
    };
    assert_eq!(path, "video (2).mp4");
    assert_eq!(fs::read(dest.path().join(path)).unwrap(), data);
    assert_eq!(fs::read(dest.path().join("video.mp4")).unwrap(), b"new");
    {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        fs::write(source.path().join("blank"), b"").unwrap();
        let job = Job::default();
        let mut item = begin("blank", &live, &snapshot, &job);
        // The creation intent must sync even for an empty file.
        let (_reader, writer) = nix::unistd::pipe().unwrap();
        item.tree.log = Some(writer.into());
        assert!(item.step(&live, &job).is_err());
        assert_eq!(job.files.load(Relaxed), 0);
        assert!(!dest.path().join("blank").exists());
    }
}

#[test]
fn a_link_is_reported_and_the_rest_of_the_folder_returns() {
    let (source, snapshot) = directory();
    let (dest, live) = directory();
    let album = source.path().join("photos");
    fs::create_dir(&album).unwrap();
    fs::write(album.join("blank"), b"").unwrap();
    std::os::unix::fs::symlink("blank", album.join("link")).unwrap();
    let job = Job::default();
    let mut item = begin("photos", &live, &snapshot, &job);
    while !item.ready {
        item.step(&live, &job).unwrap();
    }
    item.step(&live, &job).unwrap();
    assert!(dest.path().join("photos/blank").is_file());
    assert_eq!(*job.omitted.lock().unwrap(), ["link"]);
}

#[test]
fn album_spans_metadata_and_payload_budgets_and_appears_together() {
    let (source, snapshot) = directory();
    let (dest, live) = directory();
    let album = source.path().join("photos");
    fs::create_dir_all(album.join("empty")).unwrap();
    for i in 0..65 {
        fs::write(album.join(i.to_string()), vec![i; 150_000]).unwrap();
    }
    fs::write(album.join("blank"), b"").unwrap();
    let job = Job::default();
    let mut item = begin("photos", &live, &snapshot, &job);
    let mut turns = 0;
    while !item.ready {
        let before = job.bytes.load(Relaxed);
        let entries = job.entries.load(Relaxed);
        assert!(
            matches!(item.step(&live, &job).unwrap(), Progress::More(ready) if ready == item.ready)
        );
        assert!(job.bytes.load(Relaxed) - before <= MAX_PAYLOAD as u64);
        assert!(job.entries.load(Relaxed) - entries <= BATCH as u64);
        assert!(!dest.path().join("photos").exists());
        turns += 1;
        assert!(turns < 100);
    }
    assert!((2..=8).contains(&turns));
    assert!(matches!(
        item.step(&live, &job).unwrap(),
        Progress::Published(_)
    ));
    let restored = dest.path().join("photos");
    assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&restored).unwrap().count(), 67);
    assert!(restored.join("empty").is_dir());
    assert_eq!(fs::metadata(restored.join("blank")).unwrap().len(), 0);
    for i in 0..65 {
        assert_eq!(
            fs::read(restored.join(i.to_string())).unwrap(),
            vec![i; 150_000]
        );
    }
}

#[test]
fn parent_publication_requires_a_finished_file_and_no_collision() {
    let (source, snapshot) = directory();
    let (dest, live) = directory();
    let path = "home/photos/year/picture";
    fs::create_dir_all(source.path().join("home/photos/year")).unwrap();
    fs::create_dir(dest.path().join("home")).unwrap();
    fs::write(source.path().join(path), b"picture").unwrap();
    let job = Job::default();
    let mut item = begin(path, &live, &snapshot, &job);
    while !item.ready {
        item.step(&live, &job).unwrap();
        assert!(!dest.path().join("home/photos").exists());
    }
    assert!(matches!(item.step(&live,&job).unwrap(),Progress::Published(name) if name==path));
    assert_eq!(fs::read(dest.path().join(path)).unwrap(), b"picture");
    {
        let (source, snapshot) = directory();
        let (dest, live) = directory();
        fs::create_dir_all(source.path().join("photos/year")).unwrap();
        fs::write(source.path().join("photos/year/video"), b"clip").unwrap();
        let job = Job::default();
        let mut item = begin("photos/year/video", &live, &snapshot, &job);
        while !item.ready {
            item.step(&live, &job).unwrap();
        }
        fs::create_dir(dest.path().join("photos")).unwrap();
        assert!(item.step(&live, &job).is_err());
        assert_eq!(fs::read_dir(dest.path().join("photos")).unwrap().count(), 0);
    }
}
