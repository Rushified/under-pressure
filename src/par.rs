use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
pub fn threads_default() -> usize { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) }
#[cfg(target_arch = "wasm32")]
pub fn threads_default() -> usize { 1 }
pub fn par_map<T: Send, F: Fn(usize) -> T + Sync>(n: usize, threads: usize, f: F) -> Vec<T> {
    if n == 0 { return Vec::new(); }
    // wasm32 (browser / Node player): always single-threaded, tasks run in index order.
    #[cfg(target_arch = "wasm32")]
    let t = { let _ = threads; 1 };
    #[cfg(not(target_arch = "wasm32"))]
    let t = threads.max(1).min(n);
    if t == 1 { return (0..n).map(|i| f(i)).collect(); }
    let next = AtomicUsize::new(0);
    let mut slots: Vec<Option<T>> = (0..n).map(|_| None).collect();
    let fr = &f; let nr = &next;
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..t).map(|_| s.spawn(move || {
            let mut v = Vec::new();
            loop { let i = nr.fetch_add(1, Ordering::Relaxed); if i >= n { break; } v.push((i, fr(i))); }
            v
        })).collect();
        for h in hs { for (i, x) in h.join().expect("worker panicked") { slots[i] = Some(x); } }
    });
    slots.into_iter().map(|o| o.unwrap()).collect()
}
