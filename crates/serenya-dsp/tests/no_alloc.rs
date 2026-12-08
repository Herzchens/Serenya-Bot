//! The steady-state processing path must not allocate. This file holds a single
//! test because the heap profiler is process wide.

use serenya_dsp::{Effect, Processor, TransitionMixer};
use serenya_testkit::dsp::{noise_value, processor, stereo};

#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;

#[test]
fn steady_state_processing_does_not_allocate() {
    let _profiler = dhat::Profiler::builder().testing().build();
    let block = stereo(960, |n| noise_value(n) * 0.8);
    let mut out = Vec::with_capacity(Processor::output_capacity(960));
    let mut failures = Vec::new();
    for effect in Effect::ALL.into_iter().filter(|e| e.validated()) {
        if let Some(mut mixer) = TransitionMixer::new(effect) {
            let before = dhat::HeapStats::get().total_blocks;
            for _ in 0..100 {
                out.clear();
                mixer.mix(&block, &block, &mut out);
            }
            let allocations = dhat::HeapStats::get().total_blocks - before;
            if allocations != 0 {
                failures.push((effect.key(), allocations));
            }
            continue;
        }
        let mut p = processor(&[effect]);
        for _ in 0..100 {
            out.clear();
            p.process(&block, &mut out);
        }
        let before = dhat::HeapStats::get().total_blocks;
        // Ten seconds covers every internal cycle.
        for _ in 0..500 {
            out.clear();
            p.process(&block, &mut out);
        }
        let allocations = dhat::HeapStats::get().total_blocks - before;
        if allocations != 0 {
            failures.push((effect.key(), allocations));
        }
    }
    let mut mixer = serenya_dsp::SmartMixer::new(48_000, 1.2);
    let before = dhat::HeapStats::get().total_blocks;
    for _ in 0..100 {
        out.clear();
        mixer.mix(&block, &block, &mut out);
    }
    let allocations = dhat::HeapStats::get().total_blocks - before;
    assert_eq!(allocations, 0, "smart mixer");
    assert!(failures.is_empty(), "allocations: {failures:?}");
}
