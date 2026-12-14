use std::io::{self, BufRead, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use fastfind_core::{
    list_ntfs_drives, scan_mft, spawn_volume_watcher, IndexEngine, NtfsError, NtfsVolume,
    VolumeIndex, WatcherHandle,
};

const DISPLAY_LIMIT: usize = 15;

fn main() -> ExitCode {
    let drives = match list_ntfs_drives() {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            eprintln!("No NTFS volumes detected.");
            return ExitCode::FAILURE;
        }
        Err(err) => {
            eprintln!("Failed to enumerate NTFS drives: {err}");
            return ExitCode::FAILURE;
        }
    };

    let drive_labels: Vec<String> = drives.iter().map(|d| format!("{d}:")).collect();
    println!(
        "Detected NTFS drives: {} — scanning in parallel...",
        drive_labels.join(", ")
    );

    let total_start = Instant::now();
    let engine = Arc::new(IndexEngine::new());
    let mut scan_errors: Vec<(char, NtfsError)> = Vec::new();
    let mut indexed_drives: Vec<(char, u64, i64)> = Vec::new();

    // Scan every NTFS volume concurrently on its own OS thread.
    let results: Vec<(char, Result<(VolumeIndex, f64), NtfsError>)> = thread::scope(|scope| {
        let handles: Vec<_> = drives
            .iter()
            .copied()
            .map(|drive| {
                scope.spawn(move || {
                    let start = Instant::now();
                    let volume = NtfsVolume::open(drive)?;
                    let scan = scan_mft(&volume)?;
                    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                    Ok((VolumeIndex::from_scan_result(drive, scan), elapsed_ms))
                })
            })
            .collect();

        drives
            .iter()
            .copied()
            .zip(handles)
            .map(|(drive, handle)| {
                let outcome = handle.join().unwrap_or_else(|_| {
                    Err(NtfsError::Win32 {
                        operation: "scan_thread::join",
                        code: 0,
                    })
                });
                (drive, outcome)
            })
            .collect()
    });

    for (drive, outcome) in results {
        match outcome {
            Ok((vol_index, elapsed_ms)) => {
                let count = vol_index.entries.len();
                let arena_mib = vol_index.arena.len() as f64 / (1024.0 * 1024.0);
                let journal_id = vol_index.journal_id;
                let next_usn = vol_index.next_usn;
                println!(
                    "  [{drive}:] {count:>8} entries | {elapsed_ms:>7.2} ms | arena {arena_mib:.2} MiB | UsnJournalID=0x{journal_id:016X} NextUsn={next_usn}"
                );
                engine.replace_volume(vol_index);
                indexed_drives.push((drive, journal_id, next_usn));
            }
            Err(err) => {
                scan_errors.push((drive, err));
            }
        }
    }

    for (drive, err) in &scan_errors {
        match err {
            NtfsError::AccessDenied { .. } => {
                eprintln!(
                    "  [{drive}:] Access denied (ERROR_ACCESS_DENIED). Run PowerShell as Administrator."
                );
            }
            other => {
                eprintln!("  [{drive}:] Skipped: {other}");
            }
        }
    }

    if indexed_drives.is_empty() {
        eprintln!("No NTFS volumes could be indexed.");
        return ExitCode::FAILURE;
    }

    let total_elapsed_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Indexed {} total entries across {} volume(s) in {:.2} ms.",
        engine.total_entries(),
        indexed_drives.len(),
        total_elapsed_ms
    );

    // Start background USN Journal watchers for all indexed volumes.
    let mut watchers: Vec<WatcherHandle> = Vec::with_capacity(indexed_drives.len());
    for &(drive, journal_id, next_usn) in &indexed_drives {
        match spawn_volume_watcher(drive, journal_id, next_usn, Arc::clone(&engine)) {
            Ok(handle) => watchers.push(handle),
            Err(err) => eprintln!("Warning: watcher failed to start on {drive}:: {err}"),
        }
    }
    println!(
        "Live USN watchers active on {} volume(s). Type a query (supports ext:pdf;png, folder:, file:) or 'exit' to quit.",
        watchers.len()
    );

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut line = String::new();
    let mut reader = stdin.lock();

    loop {
        print!("\nsearch> ");
        let _ = stdout.flush();
        line.clear();

        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF
            Ok(_) => {}
            Err(err) => {
                eprintln!("Input error: {err}");
                break;
            }
        }

        let query = line.trim();
        if query.is_empty() {
            continue;
        }
        if query.eq_ignore_ascii_case("exit") || query.eq_ignore_ascii_case("quit") {
            break;
        }

        let start = Instant::now();
        let response = engine.search(query, DISPLAY_LIMIT);
        let search_ms = start.elapsed().as_secs_f64() * 1000.0;

        println!(
            "Found {} match(es) in {:.2} ms (showing top {}):",
            response.total_matches,
            search_ms,
            response.results.len()
        );
        for (idx, hit) in response.results.iter().enumerate() {
            let kind = if hit.is_dir { "DIR " } else { "FILE" };
            println!("  {:>2}. [{}] {}", idx + 1, kind, hit.path);
        }
    }

    for watcher in watchers {
        watcher.stop();
    }
    ExitCode::SUCCESS
}
