//! Opt-in CPU timings for the real transcript list, including its platform
//! text layout. These do not measure GPU submission or display presentation.
use std::{
    cell::RefCell,
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    List, Pixels, Window,
};

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ORBIT_SCROLL_TIMING").is_ok_and(|value| value == "1"))
}

#[derive(Default)]
struct Metrics {
    rows: usize,
    hits: usize,
    misses: usize,
    bytes: usize,
    build: Duration,
    parse: Duration,
    prepaint: Duration,
    paint: Duration,
}

thread_local! {
    static ACTIVE: RefCell<Option<Metrics>> = const { RefCell::new(None) };
    static BATCH: RefCell<Vec<Metrics>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct Span(Option<(Instant, Option<usize>)>);

impl Span {
    pub(super) fn row() -> Self {
        Self::start(None)
    }
    pub(super) fn parse(bytes: usize) -> Self {
        Self::start(Some(bytes))
    }
    fn start(bytes: Option<usize>) -> Self {
        Self(
            (enabled() && ACTIVE.with(|active| active.borrow().is_some()))
                .then(|| (Instant::now(), bytes)),
        )
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some((start, bytes)) = self.0 {
            ACTIVE.with(|active| {
                if let Some(metrics) = active.borrow_mut().as_mut() {
                    if let Some(bytes) = bytes {
                        metrics.misses += 1;
                        metrics.bytes += bytes;
                        metrics.parse += start.elapsed();
                    } else {
                        metrics.rows += 1;
                        metrics.build += start.elapsed();
                    }
                }
            });
        }
    }
}

pub(super) fn cache_hit() {
    if enabled() {
        ACTIVE.with(|active| {
            if let Some(metrics) = active.borrow_mut().as_mut() {
                metrics.hits += 1;
            }
        });
    }
}

pub(super) fn measure_list(list: List) -> gpui::AnyElement {
    if enabled() {
        TimedList(list).into_any_element()
    } else {
        list.into_any_element()
    }
}

struct TimedList(List);

impl IntoElement for TimedList {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for TimedList {
    type RequestLayoutState = <List as Element>::RequestLayoutState;
    type PrepaintState = (<List as Element>::PrepaintState, Metrics);

    fn id(&self) -> Option<ElementId> {
        self.0.id()
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.0.source_location()
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.0.request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        ACTIVE.with(|active| *active.borrow_mut() = Some(Metrics::default()));
        let start = Instant::now();
        let state = self.0.prepaint(id, inspector, bounds, layout, window, cx);
        let mut metrics = ACTIVE
            .with(|active| active.borrow_mut().take())
            .unwrap_or_default();
        metrics.prepaint = start.elapsed();
        (state, metrics)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let start = Instant::now();
        self.0
            .paint(id, inspector, bounds, layout, &mut prepaint.0, window, cx);
        prepaint.1.paint = start.elapsed();
        report(std::mem::take(&mut prepaint.1));
    }
}

fn report(metrics: Metrics) {
    BATCH.with(|batch| {
        let mut batch = batch.borrow_mut();
        let slow = metrics.prepaint + metrics.paint >= Duration::from_millis(50);
        batch.push(metrics);
        // Bound both memory and logging cost. Flush a slow frame immediately
        // so even a single hitch followed by no further input is observable.
        if batch.len() < 120 && !slow { return; }
        let mut times: Vec<_> = batch.iter().map(|m| m.prepaint + m.paint).collect();
        times.sort_unstable();
        let ms = |d: Duration| d.as_secs_f64() * 1000.;
        eprintln!(
            "[orbit:scroll] samples={} cpu_ms_p50={:.2} cpu_ms_p95={:.2} cpu_ms_max={:.2} over_50ms={} prepaint_ms_sum={:.2} paint_ms_sum={:.2} build_ms_sum={:.2} parse_ms_sum={:.2} rows={} cache_hits={} cache_misses={} parsed_bytes={}",
            times.len(), ms(times[(times.len() - 1) / 2]), ms(times[(times.len() - 1) * 95 / 100]),
            ms(times[times.len() - 1]), times.iter().filter(|t| **t >= Duration::from_millis(50)).count(),
            ms(batch.iter().map(|m| m.prepaint).sum()), ms(batch.iter().map(|m| m.paint).sum()),
            ms(batch.iter().map(|m| m.build).sum()), ms(batch.iter().map(|m| m.parse).sum()),
            batch.iter().map(|m| m.rows).sum::<usize>(), batch.iter().map(|m| m.hits).sum::<usize>(),
            batch.iter().map(|m| m.misses).sum::<usize>(), batch.iter().map(|m| m.bytes).sum::<usize>(),
        );
        batch.clear();
    });
}
