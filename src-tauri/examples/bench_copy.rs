//! Compare the engine with the plain one-file-at-a-time loop it replaced.
//! Targets are created by the benchmark and must not exist yet.
//!
//!   cargo run --release --example bench_copy -- loop   SOURCE_DIR TARGET...
//!   cargo run --release --example bench_copy -- engine SOURCE_DIR TARGET...

use ignore::WalkBuilder;
use m4ssc0py_lib::queue::{Collision, JobSpec, JobStatus, Operation, Queue};
use std::{
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(args.len() >= 3, "usage: loop|engine SOURCE_DIR TARGET...");
    let source = PathBuf::from(&args[1]);
    let targets: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();
    for target in &targets {
        assert!(!target.exists(), "{} already exists", target.display());
    }

    let started = Instant::now();
    match args[0].as_str() {
        "loop" => {
            for target in &targets {
                // The old code walked once to count and once to copy.
                WalkBuilder::new(&source).hidden(false).build().count();
                for entry in WalkBuilder::new(&source).hidden(false).build() {
                    let entry = entry.unwrap();
                    let dest = target.join(entry.path().strip_prefix(&source).unwrap());
                    if entry.path().is_dir() {
                        fs::create_dir_all(dest).unwrap();
                    } else if entry.path().is_file() {
                        fs::create_dir_all(dest.parent().unwrap()).unwrap();
                        if !dest.exists() {
                            fs::copy(entry.path(), dest).unwrap();
                        }
                    }
                }
            }
        }
        "engine" => {
            let text = |p: &PathBuf| p.to_str().unwrap().to_string();
            let queue = Queue::start(None, |_| {});
            queue
                .add(JobSpec {
                    sources: vec![text(&source)],
                    targets: targets.iter().map(text).collect(),
                    exclude: vec![],
                    gitignore: false,
                    keep_source_dir: false,
                    collision: Collision::Overwrite,
                    operation: Operation::Copy,
                    verify: false,
                })
                .unwrap();
            while queue.snapshot().jobs[0].status != JobStatus::Done {
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(queue.snapshot().jobs[0].counts.failed, 0);
        }
        other => panic!("unknown mode {other}"),
    }
    println!("{:6} {:.3}s", args[0], started.elapsed().as_secs_f64());
}
