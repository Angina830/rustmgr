//! Reproducible backend microbenchmark suite for `sys-core`.
//!
//! Run with:
//! ```powershell
//! cargo run --release -p sys-core --example bench
//! cargo run --release -p sys-core --example bench -- --json
//! ```

use std::hint::black_box;
use std::time::{Duration, Instant};

use sys_core::poller::SnapshotProducer;
use sys_core::process::{
    ProcessCollector, ProcessSearcher, ProcessSortColumn, SortDirection, build_flat_view,
    build_grouped_view, build_tree_view,
};
use sys_core::telemetry::{
    CpuCollector, DiskCollector, GpuCollector, LiveSystemCollector, NetworkCollector,
    collect_memory_telemetry,
};

struct Stats {
    name: &'static str,
    iters: usize,
    min_us: f64,
    p50_us: f64,
    p95_us: f64,
    max_us: f64,
}

fn measure<F: FnMut()>(name: &'static str, warmup: usize, iters: usize, mut f: F) -> Stats {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let min_us = samples[0];
    let p50_us = samples[iters / 2];
    let p95_idx = ((iters as f64) * 0.95).floor() as usize;
    let p95_us = samples[p95_idx.min(iters - 1)];
    let max_us = samples[iters - 1];
    Stats {
        name,
        iters,
        min_us,
        p50_us,
        p95_us,
        max_us,
    }
}

fn format_us(us: f64) -> String {
    if us >= 1000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{:.1} us", us)
    }
}

fn main() {
    let json_mode = std::env::args().any(|a| a == "--json");

    // Prime collectors so first-tick delta baselines are initialized.
    let mut proc_collector = ProcessCollector::new();
    let _ = proc_collector.collect();
    std::thread::sleep(Duration::from_millis(80));
    let processes = proc_collector.collect().expect("ProcessCollector::collect");
    let proc_count = processes.len();

    let mut cpu = CpuCollector::new();
    let mut disk = DiskCollector::new();
    let mut net = NetworkCollector::new();
    let mut gpu = GpuCollector::new();
    let mut live = LiveSystemCollector::new();
    let _ = live.collect_next(0);
    std::thread::sleep(Duration::from_millis(80));
    let mut seq = 1u64;

    let mut searcher = ProcessSearcher::new();

    let results = vec![
        measure("process_collect_ntapi", 5, 100, || {
            black_box(proc_collector.collect().ok());
        }),
        measure("view_project_flat", 10, 500, || {
            black_box(build_flat_view(
                &processes,
                ProcessSortColumn::Cpu,
                SortDirection::Descending,
            ));
        }),
        measure("view_project_grouped", 10, 500, || {
            black_box(build_grouped_view(
                &processes,
                ProcessSortColumn::Cpu,
                SortDirection::Descending,
            ));
        }),
        measure("view_project_tree", 10, 500, || {
            black_box(build_tree_view(
                &processes,
                ProcessSortColumn::Cpu,
                SortDirection::Descending,
            ));
        }),
        measure("fuzzy_search_svchost", 10, 500, || {
            black_box(searcher.search(&processes, "svchost"));
        }),
        measure("telemetry_cpu", 10, 500, || {
            black_box(cpu.collect().ok());
        }),
        measure("telemetry_memory", 10, 500, || {
            black_box(collect_memory_telemetry().ok());
        }),
        measure("telemetry_network", 5, 100, || {
            black_box(net.collect().ok());
        }),
        measure("telemetry_disk", 3, 40, || {
            black_box(disk.collect());
        }),
        measure("telemetry_gpu", 3, 40, || {
            black_box(gpu.collect());
        }),
        measure("live_full_tick", 3, 30, || {
            seq += 1;
            black_box(live.collect_next(seq).ok());
        }),
    ];

    if json_mode {
        print!("{{\"process_count\":{proc_count},\"results\":[");
        for (i, r) in results.iter().enumerate() {
            if i > 0 {
                print!(",");
            }
            print!(
                "{{\"name\":\"{}\",\"iters\":{},\"min_us\":{:.2},\"p50_us\":{:.2},\"p95_us\":{:.2},\"max_us\":{:.2}}}",
                r.name, r.iters, r.min_us, r.p50_us, r.p95_us, r.max_us
            );
        }
        println!("]}}");
    } else {
        println!("sys-core benchmark ({proc_count} live processes)");
        println!(
            "{:<24} {:>6} {:>12} {:>12} {:>12} {:>12}",
            "Benchmark", "Iters", "Min", "Median (p50)", "p95", "Max"
        );
        println!("{}", "-".repeat(82));
        for r in &results {
            println!(
                "{:<24} {:>6} {:>12} {:>12} {:>12} {:>12}",
                r.name,
                r.iters,
                format_us(r.min_us),
                format_us(r.p50_us),
                format_us(r.p95_us),
                format_us(r.max_us),
            );
        }
    }
}
