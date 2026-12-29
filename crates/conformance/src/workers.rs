//! Work that several threads share.

use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

/// What `work` gives for each of `items`, in order, or the first error. An error stops the workers.
pub fn in_parallel<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    work: impl Fn(&T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let mut done: Vec<(usize, Result<R, String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers.clamp(1, items.len().max(1)))
            .map(|_| {
                scope.spawn(|| {
                    let mut finished = Vec::new();
                    while !failed.load(Ordering::Relaxed) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            break;
                        };
                        let result = work(item);
                        if result.is_err() {
                            failed.store(true, Ordering::Relaxed);
                        }
                        finished.push((index, result));
                    }
                    finished
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| vec![(usize::MAX, Err("a worker panicked".to_string()))])
            })
            .collect()
    });
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_cells_keep_matrix_order() {
        let items: Vec<u64> = (0..40).collect();
        let squares = in_parallel(&items, 4, |n| {
            std::thread::sleep(std::time::Duration::from_millis(40 - n));
            Ok(n * n)
        })
        .unwrap();
        assert_eq!(squares, items.iter().map(|n| n * n).collect::<Vec<_>>());
    }

    #[test]
    fn a_failing_cell_fails_the_run_and_stops_new_cells() {
        let started = std::sync::atomic::AtomicUsize::new(0);
        let items: Vec<usize> = (0..100).collect();
        let result = in_parallel(&items, 2, |n| {
            started.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if *n == 3 {
                Err(format!("cell {n} broke"))
            } else {
                Ok(*n)
            }
        });
        assert_eq!(result, Err("cell 3 broke".to_string()));
        assert!(started.load(std::sync::atomic::Ordering::Relaxed) < items.len());
    }

    #[test]
    fn no_cells_and_one_worker_both_work() {
        assert_eq!(in_parallel(&Vec::<u8>::new(), 4, |n| Ok(*n)), Ok(vec![]));
        assert_eq!(in_parallel(&[1, 2, 3], 0, |n| Ok(n + 1)), Ok(vec![2, 3, 4]));
    }
}
