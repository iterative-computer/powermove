//! Work on several threads for whole-document passes (parsing, the canonical
//! hash, the integrity digest). Results never depend on the thread count:
//! WebAssembly, which has no threads here, runs everything in turn.

/// The threads a whole-document pass may use (this one included).
pub fn workers() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::sync::OnceLock;
        static WORKERS: OnceLock<usize> = OnceLock::new();
        // Several engine processes share the machine: a pass takes at most 8.
        *WORKERS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8)))
    }
    #[cfg(target_arch = "wasm32")]
    {
        1
    }
}

/// Runs `a` on another thread while `b` runs on this one.
pub fn join<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::scope(|scope| {
            let a = scope.spawn(a);
            let b = b();
            (
                a.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                b,
            )
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        (a(), b())
    }
}

/// `f(0), f(1), …, f(n - 1)` in order, computed on up to [`workers`] threads.
pub fn map<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = workers().min(n);
    if threads < 2 {
        return (0..n).map(f).collect();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    return done;
                }
                done.push((i, f(i)));
            }
        };
        let mut slots: Vec<Option<T>> = (0..n).map(|_| None).collect();
        std::thread::scope(|scope| {
            let helpers: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
            let mut place = |done: Vec<(usize, T)>| {
                for (i, value) in done {
                    slots[i] = Some(value);
                }
            };
            place(work());
            for helper in helpers {
                place(
                    helper
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                );
            }
        });
        slots
            .into_iter()
            .map(|slot| slot.expect("every index computed"))
            .collect()
    }
    #[cfg(target_arch = "wasm32")]
    {
        unreachable!("one worker")
    }
}

/// Consumes `items` and returns `[f(item) for item in items]` in order,
/// chunked across up to [`workers`] threads with zero cloning.
pub fn map_vec<T: Send, U: Send>(mut items: Vec<T>, f: impl Fn(T) -> U + Sync) -> Vec<U> {
    let n = items.len();
    let threads = workers().min(n);
    if threads < 2 {
        return items.into_iter().map(f).collect();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let chunk_size = n.div_ceil(threads);
        let mut chunks: Vec<Vec<T>> = Vec::with_capacity(threads);
        while items.len() > chunk_size {
            let split_at = items.len() - chunk_size;
            chunks.push(items.split_off(split_at));
        }
        chunks.push(items);
        chunks.reverse();
        let map_chunk = |chunk: Vec<T>| {
            // Allocate on the worker thread explicitly instead of relying on
            // `from_iter_in_place`, avoiding cross-thread realloc in mimalloc.
            let mut res = Vec::with_capacity(chunk.len());
            for item in chunk {
                res.push(f(item));
            }
            res
        };
        let results: Vec<Vec<U>> = std::thread::scope(|scope| {
            let mut it = chunks.into_iter();
            let first = it.next().unwrap();
            let handles: Vec<_> = it
                .map(|chunk| scope.spawn(|| map_chunk(chunk)))
                .collect();
            let mut out = Vec::with_capacity(threads);
            out.push(map_chunk(first));
            for h in handles {
                out.push(
                    h.join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                );
            }
            out
        });
        let mut flat = Vec::with_capacity(n);
        for chunk in results {
            flat.extend(chunk);
        }
        flat
    }
    #[cfg(target_arch = "wasm32")]
    {
        unreachable!("one worker")
    }
}

/// Applies `f` to every element of `slice` in parallel chunks across up to
/// [`workers`] threads.
pub fn for_each_mut<T: Send>(slice: &mut [T], f: impl Fn(&mut T) + Sync) {
    let n = slice.len();
    let threads = workers().min(n);
    if threads < 2 {
        for item in slice {
            f(item);
        }
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let chunk_size = n.div_ceil(threads);
        std::thread::scope(|scope| {
            let mut chunks = slice.chunks_mut(chunk_size);
            let first = chunks.next().unwrap();
            let handles: Vec<_> = chunks
                .map(|chunk| {
                    scope.spawn(|| {
                        for item in chunk {
                            f(item);
                        }
                    })
                })
                .collect();
            for item in first {
                f(item);
            }
            for h in handles {
                h.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            }
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        unreachable!("one worker")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_keeps_order_and_covers_every_index() {
        let out = map(1000, |i| i * 3);
        assert_eq!(out, (0..1000).map(|i| i * 3).collect::<Vec<_>>());
        assert!(map(0, |i| i).is_empty());
        assert_eq!(map(1, |i| i + 7), vec![7]);
    }

    #[test]
    fn join_runs_both() {
        assert_eq!(join(|| 1, || 2), (1, 2));
    }
}
