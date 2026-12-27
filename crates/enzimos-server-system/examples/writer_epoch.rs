//! Exercise the real record decision in a disposable M0 guest only.
#[cfg(all(feature = "m0-guest", debug_assertions))]
fn main() {
    use enzimos_server_system::storage::smart_pools::{
        Assembly, Store, activation, backend,
        writers::{Capacity, budget, request::Request},
    };
    let [_, spec, pool, area]: [String; 4] =
        std::env::args().collect::<Vec<_>>().try_into().unwrap();
    assert!(std::path::Path::new("/run/spf-manifest.json").is_file());
    let mut store = Store::open(backend::mount(&spec).unwrap()).unwrap();
    let Assembly::Ready { revision, layout } = store.reconcile(&pool).unwrap() else {
        panic!("pool not ready")
    };
    use std::io::{Read, Write};
    assert_eq!(layout.folders.len(), 1);
    let f = &layout.folders[0];
    assert_eq!(f.area, area);
    // Synthetic identity for a direct storage test. No SMB claims.
    let req = Request::parse(&format!(
        "SP1 {} 11 20000 S-1-5-21-3-4-5-6 2 2 1048576\n",
        f.id
    ))
    .unwrap();
    let charge = budget::reserve(&req, Some(0)).unwrap();
    let target = if std::env::var("CUT").as_deref() == Ok("failed") {
        1 << 30
    } else {
        0
    };
    let budget::Preparation::Ready(head) = store
        .prepare_writers(&revision, &area, charge, target, &Default::default())
        .unwrap()
    else {
        panic!("insufficient capacity")
    };
    let cohort = store.begin_writers(&head, &area).unwrap();
    let live = cohort.validate(&store).unwrap();
    assert_eq!(live.folders, layout.folders);
    if target != 0 {
        assert_eq!(live.areas.len(), 1);
        for (id, dev) in &live.areas[0].devices {
            let delta = dev.bytes - layout.areas[0].devices[id].bytes;
            assert_eq!(delta, 512 << 20);
            println!("grew verified leg by {delta} bytes");
        }
    }
    let ticket = cohort.enqueue(&req).unwrap();
    assert_eq!(cohort.dispatch(), Some(ticket));
    assert_eq!(
        budget::assess(&pool, &live, &area, charge, 0, &Default::default()).unwrap(),
        Capacity::Ready
    );
    let mut bytes = vec![0; req.bytes];
    std::io::stdin().read_exact(&mut bytes).unwrap();
    let path = std::path::PathBuf::from(activation::path(&pool, &area))
        .join(format!("f{}", f.id))
        .join("witness");
    let mut witness = std::fs::File::create_new(path).unwrap();
    witness.write_all(&bytes).unwrap();
    witness.sync_all().unwrap();
    drop(witness);
    let mut ack = false;
    cohort
        .complete(&store, ticket, req.edits > 0, || ack = true)
        .unwrap();
    assert!(ack);
    println!(
        "writer admission generation {} synced and acknowledged",
        cohort.revision.generation
    );
}
#[cfg(not(all(feature = "m0-guest", debug_assertions)))]
fn main() {
    std::process::exit(2)
}
