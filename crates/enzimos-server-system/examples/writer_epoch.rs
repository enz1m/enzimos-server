//! Exercise the real record decision in a disposable M0 guest only.
#[cfg(all(feature = "m0-guest", debug_assertions))]
fn main() {
    use enzimos_server_system::storage::smart_pools::{Assembly, Store, backend};
    let [_, spec, pool, area]: [String; 4] =
        std::env::args().collect::<Vec<_>>().try_into().unwrap();
    assert!(std::path::Path::new("/run/spf-manifest.json").is_file());
    let mut store = Store::open(backend::mount(&spec).unwrap()).unwrap();
    let Assembly::Ready { revision, .. } = store.reconcile(&pool).unwrap() else {
        panic!("pool not ready")
    };
    let head = store.open_writer_epoch(&revision, &area).unwrap();
    println!("writer admission generation {}", head.generation);
}
#[cfg(not(all(feature = "m0-guest", debug_assertions)))]
fn main() {
    std::process::exit(2)
}
