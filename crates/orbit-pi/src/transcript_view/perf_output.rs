//! Bounded, best-effort diagnostics. Only the worker aggregates or writes;
//! a slow stderr must never make the UI wait for a log consumer.
use std::{
    io::{self, Write},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
        Arc, OnceLock,
    },
    time::Duration,
};

const QUEUE_CAPACITY: usize = 256;
const BATCH_SIZE: usize = 120;
const IDLE_FLUSH: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_millis(50);

#[derive(Debug, Default)]
pub(super) struct Metrics {
    pub rows: usize,
    pub hits: usize,
    pub misses: usize,
    pub bytes: usize,
    pub build: Duration,
    pub parse: Duration,
    pub prepaint: Duration,
    pub paint: Duration,
}

impl Metrics {
    fn cpu(&self) -> Duration {
        self.prepaint + self.paint
    }
}

#[derive(Debug)]
struct Reporter {
    sender: SyncSender<Metrics>,
    dropped: Arc<AtomicU64>,
}

impl Reporter {
    fn submit(&self, metrics: Metrics) {
        if self.sender.try_send(metrics).is_err() {
            // Full or disconnected: diagnostics are best effort, never backpressure
            // the renderer. A subsequent successful report exposes sample loss.
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

static REPORTER: OnceLock<Reporter> = OnceLock::new();

/// Initialize before list painting, and only when diagnostics are enabled.
pub(super) fn prepare() {
    REPORTER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let worker_dropped = dropped.clone();
        // Detached for the process lifetime: shutdown must not join a thread
        // that may be blocked on stderr. Pending diagnostics can be lost at exit.
        // Output failure exits the worker and disconnects the receiver, so
        // future UI submissions fail immediately. No retry or UI error output.
        std::thread::spawn(move || {
            collect(receiver, &worker_dropped, &mut io::stderr(), IDLE_FLUSH)
        });
        Reporter { sender, dropped }
    });
}

pub(super) fn report(metrics: Metrics) {
    if let Some(reporter) = REPORTER.get() {
        reporter.submit(metrics);
    }
}

fn collect(
    receiver: Receiver<Metrics>,
    dropped: &AtomicU64,
    writer: &mut impl Write,
    idle: Duration,
) -> io::Result<()> {
    let mut batch = Vec::with_capacity(BATCH_SIZE);
    loop {
        match receiver.recv_timeout(idle) {
            Ok(metrics) => {
                let slow = metrics.cpu() >= SLOW;
                batch.push(metrics);
                if slow || batch.len() == BATCH_SIZE {
                    flush(&mut batch, dropped, writer)?;
                }
            }
            Err(RecvTimeoutError::Timeout) => flush(&mut batch, dropped, writer)?,
            Err(RecvTimeoutError::Disconnected) => {
                flush(&mut batch, dropped, writer)?;
                return Ok(());
            }
        }
    }
}

/// Nearest-rank percentile. Empty input has no percentile; a one-sample batch
/// reports that sample at every percentile. Caller sorts ascending first.
fn percentile(sorted: &[Duration], percent: usize) -> Option<Duration> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (sorted.len() * percent.min(100)).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

fn flush(batch: &mut Vec<Metrics>, dropped: &AtomicU64, writer: &mut impl Write) -> io::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut times: Vec<_> = batch.iter().map(Metrics::cpu).collect();
    times.sort_unstable();
    let ms = |d: Duration| d.as_secs_f64() * 1000.;
    writeln!(writer,
        "[orbit:scroll] samples={} cpu_ms_p50={:.2} cpu_ms_p95={:.2} cpu_ms_p99={:.2} cpu_ms_max={:.2} over_50ms={} prepaint_ms_sum={:.2} paint_ms_sum={:.2} build_ms_sum={:.2} parse_ms_sum={:.2} rows={} cache_hits={} cache_misses={} parsed_bytes={} dropped_samples={}",
        times.len(), ms(percentile(&times, 50).unwrap_or_default()),
        ms(percentile(&times, 95).unwrap_or_default()), ms(percentile(&times, 99).unwrap_or_default()),
        ms(times[times.len() - 1]), times.iter().filter(|t| **t >= SLOW).count(),
        ms(batch.iter().map(|m| m.prepaint).sum()), ms(batch.iter().map(|m| m.paint).sum()),
        ms(batch.iter().map(|m| m.build).sum()), ms(batch.iter().map(|m| m.parse).sum()),
        batch.iter().map(|m| m.rows).sum::<usize>(), batch.iter().map(|m| m.hits).sum::<usize>(),
        batch.iter().map(|m| m.misses).sum::<usize>(), batch.iter().map(|m| m.bytes).sum::<usize>(),
        dropped.swap(0, Ordering::Relaxed),
    )?;
    batch.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ms: u64) -> Metrics {
        Metrics {
            prepaint: Duration::from_millis(ms),
            ..Metrics::default()
        }
    }

    #[test]
    fn percentiles_cover_empty_single_and_tail_samples() {
        assert_eq!(percentile(&[], 99), None);
        let one = [Duration::from_millis(3)];
        for p in [50, 95, 99] {
            assert_eq!(percentile(&one, p), Some(one[0]));
        }
        let mut values = vec![Duration::from_millis(1); 120];
        values[118] = Duration::from_millis(40);
        values[119] = Duration::from_millis(80);
        assert_eq!(percentile(&values, 50), Some(Duration::from_millis(1)));
        assert_eq!(percentile(&values, 95), Some(Duration::from_millis(1)));
        assert_eq!(percentile(&values, 99), Some(Duration::from_millis(40)));
        assert_eq!(percentile(&one.repeat(2), 99), Some(one[0]));
    }

    #[test]
    fn blocked_writer_does_not_block_submission_and_counts_drops() {
        struct BlockedWriter {
            entered: mpsc::Sender<()>,
            release: Receiver<()>,
        }
        impl Write for BlockedWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.entered.send(()).unwrap();
                self.release.recv().unwrap();
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    format!("blocked {} bytes", bytes.len()),
                ))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        let reporter = Reporter {
            sender,
            dropped: dropped.clone(),
        };
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            collect(
                receiver,
                &dropped,
                &mut BlockedWriter {
                    entered: entered_tx,
                    release: release_rx,
                },
                IDLE_FLUSH,
            )
        });
        reporter.submit(sample(60));
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // Worker is deliberately stopped inside Write, so the queue fills.
        let (done_tx, done_rx) = mpsc::channel();
        let producer = std::thread::spawn(move || {
            reporter.submit(sample(1));
            for _ in 0..10 {
                reporter.submit(sample(1));
            }
            done_tx.send(reporter).unwrap();
        });
        let submitted = done_rx.recv_timeout(Duration::from_secs(2));
        // Always release the worker, even if a regression blocked the producer.
        release_tx.send(()).unwrap();
        assert!(worker.join().unwrap().is_err());
        producer.join().unwrap();
        let reporter = submitted.expect("submission must complete before the writer is released");
        assert_eq!(reporter.dropped.load(Ordering::Relaxed), 10);
        reporter.submit(sample(1));
        assert_eq!(reporter.dropped.load(Ordering::Relaxed), 11);
    }

    #[test]
    fn partial_batch_flushes_on_idle_without_another_frame() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.try_send(sample(3)).unwrap();
        struct NotifyWriter(mpsc::Sender<Vec<u8>>);
        impl Write for NotifyWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.send(bytes.to_vec()).unwrap();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (out_tx, out_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            collect(
                receiver,
                &AtomicU64::new(0),
                &mut NotifyWriter(out_tx),
                Duration::from_millis(10),
            )
        });
        assert!(!out_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_empty());
        drop(sender);
        // Keep the output receiver alive until the writer has finished.
        assert!(worker.join().unwrap().is_ok());
    }

    #[test]
    fn reports_percentiles_counters_and_resets_dropped_count() {
        let mut batch = vec![sample(10), sample(60)];
        batch[0].hits = 3;
        let dropped = AtomicU64::new(7);
        let mut output = Vec::new();
        flush(&mut batch, &dropped, &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        for field in [
            "samples=2",
            "cpu_ms_p99=60.00",
            "over_50ms=1",
            "cache_hits=3",
            "dropped_samples=7",
        ] {
            assert!(output.contains(field), "{output}");
        }
        assert!(batch.is_empty());
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }
}
