//! The `serve --workers N` process pool.
//!
//! Servo is `!Send` and keeps process-global state (see the research in the
//! engine docs), so the only way to render different pages in parallel is one
//! engine per OS process. This module is the **orchestrator** that runs in the
//! parent process: it owns no Servo engine itself, but spawns N worker
//! subprocesses — each just `servo-shot serve --workers 1` — and multiplexes
//! the stdin request stream across them.
//!
//! Concurrency is done with threads + an mpsc channel rather than an async
//! runtime (no extra dependency): one reader thread drains our own stdin, one
//! reader thread drains each worker's stdout, and a single scheduler loop owns
//! all the mutable state (the queue, per-worker idle/busy status, the worker
//! stdin handles, and our stdout). Every state change happens in that one loop,
//! so no locking is needed.
//!
//! Lifecycle handled here:
//!   - **Distribution** — each queued request goes to the next idle worker.
//!   - **Restart / backfill** — a worker that exits (hit `--max-renders`, or
//!     crashed) is respawned to keep the pool at N while work remains.
//!   - **Crash recovery** — a request in flight when its worker dies is
//!     re-queued (up to [`MAX_ATTEMPTS`] times) so it lands on another worker;
//!     a request that repeatedly kills its worker gets an error response
//!     instead of looping forever.
//!
//! Responses are written in COMPLETION order, not input order; callers that
//! care should put an `"id"` field on each request (the worker echoes it back,
//! and crash-error responses synthesized here echo it too).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread;

use crate::error::{Error, Result};

/// How many times a single request may be retried after the worker handling it
/// died, before we give up and return an error for it. Bounds the damage from a
/// "poison" page that reliably crashes (e.g. OOMs) the engine.
const MAX_ATTEMPTS: u8 = 5;

/// A queued request: the raw JSON line plus how many workers have already died
/// while attempting it.
type Job = (String, u8);

/// Events the scheduler loop reacts to, funneled through one mpsc channel.
enum Event {
    /// A request line read from our own stdin.
    Request(String),
    /// Our stdin reached EOF; no more requests will arrive.
    StdinClosed,
    /// A response line from worker `worker`.
    Response { worker: usize, line: String },
    /// Worker `worker`'s stdout closed — it has exited.
    Exited { worker: usize },
}

/// One worker subprocess and the scheduler's view of it.
struct Worker {
    child: Child,
    /// The worker's stdin (we write requests here). `None` once it has exited.
    stdin: Option<ChildStdin>,
    /// The job currently in flight on this worker, if any — kept so it can be
    /// re-queued if the worker dies mid-render.
    busy: Option<Job>,
}

/// Run the orchestrator: spawn `workers` worker processes and pump the stdin
/// request stream through them until stdin closes and all work drains.
pub(crate) fn run_pool(workers: usize, max_renders: u64) -> Result<()> {
    let exe = std::env::current_exe().map_err(|e| Error::io("locating current executable", e))?;
    let (tx, rx) = mpsc::channel::<Event>();

    // Feed our own stdin into the channel, one request line at a time.
    {
        let tx = tx.clone();
        thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(l) if l.trim().is_empty() => continue,
                    Ok(l) => {
                        if tx.send(Event::Request(l)).is_err() {
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(Event::StdinClosed);
        });
    }

    let mut pool: Vec<Worker> = Vec::with_capacity(workers);
    for id in 0..workers {
        pool.push(spawn_worker(&exe, max_renders, id, &tx)?);
    }

    let mut queue: VecDeque<Job> = VecDeque::new();
    let mut idle: Vec<usize> = (0..workers).collect();
    let mut stdin_open = true;
    let mut outstanding: usize = 0; // accepted requests not yet responded to
    let stdout = std::io::stdout();

    loop {
        // Hand queued jobs to idle workers.
        while !queue.is_empty() {
            let Some(wid) = idle.pop() else { break };
            let (line, attempts) = queue.pop_front().expect("queue non-empty");
            let written = pool[wid]
                .stdin
                .as_mut()
                .map(|si| writeln!(si, "{line}").and_then(|()| si.flush()).is_ok())
                .unwrap_or(false);
            if written {
                pool[wid].busy = Some((line, attempts));
            } else {
                // The worker died before we could hand it the job. Put the job
                // back and drop the dead pipe; the pending `Exited` event will
                // respawn this slot. Don't return `wid` to `idle`.
                queue.push_front((line, attempts));
                pool[wid].stdin = None;
                break;
            }
        }

        // Done: stdin closed, queue drained, nothing in flight.
        if !stdin_open && queue.is_empty() && outstanding == 0 {
            break;
        }

        let Ok(event) = rx.recv() else { break };
        match event {
            Event::Request(line) => {
                outstanding += 1;
                queue.push_back((line, 0));
            }
            Event::StdinClosed => stdin_open = false,
            Event::Response { worker, line } => {
                {
                    let mut out = stdout.lock();
                    writeln!(out, "{line}").map_err(|e| Error::io("writing pool response", e))?;
                    out.flush().map_err(|e| Error::io("flushing pool response", e))?;
                }
                outstanding -= 1;
                pool[worker].busy = None;
                idle.push(worker);
            }
            Event::Exited { worker } => {
                // If a job was in flight, the worker crashed mid-render. Retry
                // it on another worker, or give up after MAX_ATTEMPTS.
                if let Some((line, attempts)) = pool[worker].busy.take() {
                    if attempts + 1 >= MAX_ATTEMPTS {
                        let resp = error_response(
                            &line,
                            &format!("worker died {MAX_ATTEMPTS} times handling this request"),
                        );
                        let mut out = stdout.lock();
                        writeln!(out, "{resp}").map_err(|e| Error::io("writing pool response", e))?;
                        out.flush().map_err(|e| Error::io("flushing pool response", e))?;
                        outstanding -= 1;
                    } else {
                        queue.push_front((line, attempts + 1));
                    }
                }

                pool[worker].stdin = None;
                let _ = pool[worker].child.wait();
                idle.retain(|&w| w != worker); // drop any stale idle entry

                // Backfill to keep the pool at N while there is work to do.
                if stdin_open || !queue.is_empty() || outstanding > 0 {
                    pool[worker] = spawn_worker(&exe, max_renders, worker, &tx)?;
                    idle.push(worker);
                }
            }
        }
    }

    // Drain: closing each worker's stdin makes its serve loop hit EOF and exit.
    for worker in &mut pool {
        worker.stdin = None;
    }
    for worker in &mut pool {
        let _ = worker.child.wait();
    }
    Ok(())
}

/// Spawn one `servo-shot serve --workers 1 --max-renders M` child, wired up with
/// piped stdin/stdout (stderr inherited so Servo's logs pass through), and start
/// a thread draining its stdout into the scheduler channel.
fn spawn_worker(exe: &Path, max_renders: u64, id: usize, tx: &Sender<Event>) -> Result<Worker> {
    let mut child = Command::new(exe)
        .arg("serve")
        .arg("--workers")
        .arg("1")
        .arg("--max-renders")
        .arg(max_renders.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| Error::io("spawning worker process", e))?;

    let stdout = child.stdout.take().expect("worker stdout was piped");
    let stdin = child.stdin.take().expect("worker stdin was piped");

    let tx = tx.clone();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(l) => {
                    if tx.send(Event::Response { worker: id, line: l }).is_err() {
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(Event::Exited { worker: id });
    });

    Ok(Worker {
        child,
        stdin: Some(stdin),
        busy: None,
    })
}

/// Build a `{"ok":false,"error":…}` response for a request the pool could not
/// complete, echoing the request's `id` if it had one.
fn error_response(request: &str, msg: &str) -> String {
    let mut resp = serde_json::json!({ "ok": false, "error": msg });
    if let Some(id) = serde_json::from_str::<serde_json::Value>(request)
        .ok()
        .and_then(|v| v.get("id").cloned())
        && let Some(obj) = resp.as_object_mut()
    {
        obj.insert("id".to_string(), id);
    }
    resp.to_string()
}
