//! wp-play: a tiny command-line player for testing the engine with the real
//! device output (WASAPI on Windows, with the Media Foundation fallback
//! decoder; cpal elsewhere).
//!
//! ```text
//! wp-play [--seconds N] [--pause-at S --resume-at S] [--seek-at S --seek-to P] <files…>
//! ```
//!
//! Plays the files one after another, gaplessly. Prints the state and the
//! position once a second and every engine event as it arrives.
//!
//! * `--seconds N` stops after N seconds (wall clock) if playback has not
//!   finished by then.
//! * `--pause-at S` pauses S seconds after the start; `--resume-at S`
//!   resumes at S seconds (wall clock, both from the start). `--resume-at`
//!   alone resumes after a device error paused playback.
//! * `--seek-at S --seek-to P` seeks to P seconds in the current track, S
//!   seconds after the start.
//!
//! Exit code: 0 when playback finished (or the time limit was reached) with
//! no failed track and no device error; 1 otherwise; 2 for bad arguments.
//! Before exiting it prints the CPU time the process used.

fn main() {
    std::process::exit(player::run());
}

mod player {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use wp_audio::engine::{AudioEngine, Callbacks, EngineEvent, EngineOptions, EngineTrack};
    use wp_audio::output::system_output;

    struct Args {
        seconds: Option<f64>,
        pause_at: Option<f64>,
        resume_at: Option<f64>,
        seek_at: Option<f64>,
        seek_to: Option<f64>,
        files: Vec<String>,
    }

    const USAGE: &str = "usage: wp-play [--seconds N] [--pause-at S --resume-at S] \
                         [--seek-at S --seek-to P] <files...>";

    fn parse_args() -> Result<Args, String> {
        let mut a = Args {
            seconds: None,
            pause_at: None,
            resume_at: None,
            seek_at: None,
            seek_to: None,
            files: Vec::new(),
        };
        let mut it = std::env::args_os().skip(1);
        while let Some(arg) = it.next() {
            let arg = arg
                .into_string()
                .map_err(|s| format!("not a Unicode argument: {}", s.to_string_lossy()))?;
            let mut number = |name: &str| -> Result<f64, String> {
                let v = it
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| format!("{name} needs a number"))?;
                match v.parse::<f64>() {
                    Ok(x) if x.is_finite() && x >= 0.0 => Ok(x),
                    _ => Err(format!("{name}: not a number of seconds: {v}")),
                }
            };
            match arg.as_str() {
                "--seconds" => a.seconds = Some(number("--seconds")?),
                "--pause-at" => a.pause_at = Some(number("--pause-at")?),
                "--resume-at" => a.resume_at = Some(number("--resume-at")?),
                "--seek-at" => a.seek_at = Some(number("--seek-at")?),
                "--seek-to" => a.seek_to = Some(number("--seek-to")?),
                "-h" | "--help" => return Err(String::new()),
                s if s.starts_with("--") => return Err(format!("unknown option {s}")),
                _ => a.files.push(arg),
            }
        }
        if a.files.is_empty() {
            return Err("no files given".to_owned());
        }
        if let (Some(p), Some(r)) = (a.pause_at, a.resume_at) {
            if r <= p {
                return Err("--resume-at must come after --pause-at".to_owned());
            }
        }
        if a.seek_at.is_some() != a.seek_to.is_some() {
            return Err("--seek-at and --seek-to go together".to_owned());
        }
        Ok(a)
    }

    /// CPU time (user + kernel) of this process in seconds.
    #[cfg(windows)]
    fn process_cpu_seconds() -> Option<f64> {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: the pseudo handle of the current process and four live
        // out-parameters.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) }.ok()?;
        let t = |f: FILETIME| {
            (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) as f64 * 1e-7
        };
        Some(t(k) + t(u))
    }

    /// CPU time (user + kernel) of this process in seconds: fields 14 and
    /// 15 of `/proc/self/stat`, in clock ticks (100 per second on Linux).
    #[cfg(not(windows))]
    fn process_cpu_seconds() -> Option<f64> {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        // The command name (field 2) may contain spaces; skip past it.
        let rest = &stat[stat.rfind(')')? + 1..];
        let mut fields = rest.split_ascii_whitespace().skip(11);
        let user: u64 = fields.next()?.parse().ok()?;
        let kernel: u64 = fields.next()?.parse().ok()?;
        Some((user + kernel) as f64 / 100.0)
    }

    pub fn run() -> i32 {
        let args = match parse_args() {
            Ok(a) => a,
            Err(msg) => {
                if !msg.is_empty() {
                    eprintln!("wp-play: {msg}");
                }
                eprintln!("{USAGE}");
                return 2;
            }
        };
        #[cfg(windows)]
        wp_audio::mf::register();

        let files = Arc::new(args.files);
        let next_files = Arc::clone(&files);
        let (tx, rx) = mpsc::channel::<(Instant, EngineEvent)>();
        // Track ids are 1-based indices into `files`.
        let callbacks = Callbacks::new(
            move |finished| {
                let i = usize::try_from(finished).ok()?;
                next_files
                    .get(i)
                    .map(|p| EngineTrack::new(finished + 1, p.clone()))
            },
            move |e| {
                let _ = tx.send((Instant::now(), e));
            },
        );
        let engine = match AudioEngine::new(callbacks, EngineOptions::device(system_output())) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("wp-play: {e}");
                return 1;
            }
        };
        println!("output rate: {} Hz", engine.output_sample_rate());

        let t0 = Instant::now();
        let cpu0 = process_cpu_seconds();
        engine.play(EngineTrack::new(1, files[0].clone()), 0.0);

        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let mut pause_at = args.pause_at.map(at);
        let mut resume_at = args.resume_at.map(at);
        let mut seek_at = args.seek_at.map(at);
        let limit = args.seconds.map(at);
        let mut next_tick = t0 + Duration::from_secs(1);
        let mut failures = 0u32;
        let mut finished = false;
        let mut timed_out = false;

        loop {
            let now = Instant::now();
            let mut deadline = next_tick;
            for d in [pause_at, resume_at, seek_at, limit].into_iter().flatten() {
                deadline = deadline.min(d);
            }
            match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok((when, e)) => {
                    let t = when.duration_since(t0).as_secs_f64();
                    match &e {
                        EngineEvent::TrackStarted { id } => {
                            let si = engine.stream_info();
                            let name = usize::try_from(*id)
                                .ok()
                                .and_then(|i| i.checked_sub(1))
                                .and_then(|i| files.get(i))
                                .map_or("?", |s| s.as_str());
                            println!(
                                "[{t:7.3}] event: track {id} started: {name} ({} {} Hz {} ch {} kbps {:.3} s)",
                                si.codec, si.sample_rate, si.channels, si.bitrate_kbps, si.duration
                            );
                        }
                        EngineEvent::TrackFailed { .. } | EngineEvent::DeviceError { .. } => {
                            failures += 1;
                            println!("[{t:7.3}] event: {e:?}");
                        }
                        EngineEvent::PlaybackFinished => {
                            println!("[{t:7.3}] event: playback finished");
                            finished = true;
                        }
                        _ => println!("[{t:7.3}] event: {e:?}"),
                    }
                    if finished {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let now = Instant::now();
            if pause_at.is_some_and(|d| now >= d) {
                pause_at = None;
                println!("[{:7.3}] pause", now.duration_since(t0).as_secs_f64());
                engine.pause();
            }
            if resume_at.is_some_and(|d| now >= d) {
                resume_at = None;
                println!("[{:7.3}] resume", now.duration_since(t0).as_secs_f64());
                engine.resume();
            }
            if seek_at.is_some_and(|d| now >= d) {
                seek_at = None;
                let to = args.seek_to.unwrap_or(0.0);
                println!(
                    "[{:7.3}] seek to {to:.3} s",
                    now.duration_since(t0).as_secs_f64()
                );
                engine.seek(to);
            }
            if now >= next_tick {
                next_tick += Duration::from_secs(1);
                println!(
                    "[{:7.3}] {:?} track {} at {:.3} / {:.3} s",
                    now.duration_since(t0).as_secs_f64(),
                    engine.state(),
                    engine.current_id(),
                    engine.position(),
                    engine.duration()
                );
            }
            if limit.is_some_and(|d| now >= d) {
                println!(
                    "[{:7.3}] time limit reached",
                    now.duration_since(t0).as_secs_f64()
                );
                timed_out = true;
                break;
            }
        }

        let wall = t0.elapsed().as_secs_f64();
        let state = engine.state();
        drop(engine);
        println!(
            "stopped after {:.3} s (state was {state:?}); shutdown took {:.0} ms",
            wall,
            (t0.elapsed().as_secs_f64() - wall) * 1000.0
        );
        if let (Some(a), Some(b)) = (cpu0, process_cpu_seconds()) {
            let used = b - a;
            println!(
                "cpu: {used:.3} s over {wall:.3} s = {:.2} %",
                used / wall.max(1e-9) * 100.0
            );
        }
        if failures == 0 && (finished || timed_out) {
            0
        } else {
            1
        }
    }
}
