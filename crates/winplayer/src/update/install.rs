//! Puts a new version in place of the program that runs, on a click
//! ([`run`], on a worker thread; Windows and Linux).
//!
//! 1. The version file is fetched again, so that the hash and the file
//!    belong together, and nothing that is not newer is taken.
//! 2. The package goes beside the program ([`Beside::Part`]), which is the
//!    same disk. Size and SHA-256 have to be right before it is looked at.
//! 3. The new program ([`Beside::New`]) has to be one for this computer, and
//!    has to run and say its version ([`version_of`]).
//! 4. Only now is the program itself touched ([`exchange`]).
//!
//! Until 4 everything can be cancelled, and whatever goes wrong the program
//! is as it was and what was downloaded is deleted.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::package::{is_program, Beside, Kind, Place};
use super::sha256::Sha256;
use super::{is_newer, parse_manifest, Failure, Fetcher, Step};

/// The new version has to say what it is within this time. (A virus scanner
/// looks at it first.)
const VERSION_LIMIT: Duration = Duration::from_secs(30);
/// Another program that has a file open (a virus scanner) lets go of it
/// within this time.
const BUSY_LIMIT: Duration = Duration::from_secs(4);
const RETRY_EVERY: Duration = Duration::from_millis(50);
/// Two reports of the progress are at least this far apart.
const REPORT_EVERY: Duration = Duration::from_millis(150);

/// The argument that makes the program say its version and end.
pub const VERSION_ARG: &str = "--version";

/// What it says.
pub fn version_line(version: &str) -> String {
    format!("WinPlayer {version}")
}

// ---------------------------------------------------------------------------
// The job, shared with the UI thread
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Hold {
    /// To delete when the job is cancelled.
    files: Vec<PathBuf>,
    /// The program has been replaced.
    exchanged: bool,
}

/// An update under way. The UI thread keeps it to follow and to cancel it.
pub struct Job {
    cancelled: AtomicBool,
    percent: AtomicU8,
    restarting: AtomicBool,
    /// Held while the program is exchanged, so that nobody ends the process
    /// in the middle of it.
    hold: Mutex<Hold>,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job")
            .field("step", &self.step())
            .finish_non_exhaustive()
    }
}

impl Job {
    /// A new one; `changed` is called on the worker thread when
    /// [`step`](Self::step) has something new.
    pub fn new(changed: impl Fn() + Send + Sync + 'static) -> Job {
        Job {
            cancelled: AtomicBool::new(false),
            percent: AtomicU8::new(0),
            restarting: AtomicBool::new(false),
            hold: Mutex::default(),
            changed: Box::new(changed),
        }
    }

    /// How far it is.
    pub fn step(&self) -> Step {
        if self.restarting.load(Ordering::SeqCst) {
            Step::Restarting
        } else {
            Step::Downloading(self.percent.load(Ordering::SeqCst))
        }
    }

    /// Ends it and deletes what was downloaded. False if it is too late: the
    /// program has been replaced. (Waits for that if it is happening now.)
    pub fn cancel(&self) -> bool {
        self.cancelled.store(true, Ordering::SeqCst);
        let mut hold = self.hold();
        // (What is in use, as the new exe while it says its version, is for
        // `delete_rest`.)
        hold.files.retain(|f| remove_own(f).is_err());
        !hold.exchanged
    }

    /// After [`cancel`](Self::cancel), on the worker thread: waits for what
    /// could not be deleted.
    fn delete_rest(&self) {
        let end = Instant::now() + BUSY_LIMIT;
        while !self.hold().files.is_empty() && Instant::now() < end {
            std::thread::sleep(RETRY_EVERY);
            self.cancel();
        }
    }

    fn hold(&self) -> MutexGuard<'_, Hold> {
        self.hold.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn check(&self) -> Result<(), Stop> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        Ok(())
    }

    /// Makes a new file that goes away with the job.
    fn create(&self, path: &Path) -> Result<File, Stop> {
        let mut hold = self.hold();
        self.check()?;
        // (One that was cancelled a moment ago may still have it open.)
        patiently(|| remove_own(path))?;
        let mut how = OpenOptions::new();
        how.write(true).create_new(true);
        // (Runnable from the start, for its owner; the permissions of the
        // program itself follow.)
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o700);
        let file = patiently(|| how.open(path))?;
        hold.files.push(path.to_owned());
        Ok(file)
    }
}

/// Why [`run`] did not replace the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The user, or the end of the program.
    Cancelled,
    /// Something went wrong.
    Failed(Failure),
}

impl From<Failure> for Stop {
    fn from(f: Failure) -> Stop {
        Stop::Failed(f)
    }
}

impl From<io::Error> for Stop {
    fn from(e: io::Error) -> Stop {
        Stop::Failed(match e.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded | ErrorKind::FileTooLarge => {
                Failure::DiskFull
            }
            ErrorKind::InvalidData => Failure::Damaged,
            _ => Failure::NoAccess,
        })
    }
}

// ---------------------------------------------------------------------------
// From the click to the exchange
// ---------------------------------------------------------------------------

/// What [`run`] needs to know.
#[derive(Clone, Copy)]
pub struct Order<'a> {
    /// What is replaced.
    pub place: &'a Place,
    /// The address of the version file.
    pub url: &'a str,
    /// The version that runs.
    pub current: &'a str,
    /// The way to the network.
    pub fetcher: &'a dyn Fetcher,
    /// Asks a program for its version ([`version_of`]).
    pub version_of: &'a dyn Fn(&Path) -> Option<String>,
}

impl std::fmt::Debug for Order<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Order")
            .field("place", self.place)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// Downloads the new version and exchanges the program (see the module
/// docs). Blocks: call it on a worker thread.
pub fn run(order: &Order<'_>, job: &Job) -> Result<Exchanged, Stop> {
    let result = prepare(order, job);
    if result.is_err() {
        // (Not after a success: `exchange` has used what it made.)
        job.cancel();
        job.delete_rest();
    }
    result
}

fn prepare(order: &Order<'_>, job: &Job) -> Result<Exchanged, Stop> {
    let Place { kind, program, .. } = order.place;
    let text = order
        .fetcher
        .fetch(order.url)
        .and_then(|body| parse_manifest(&body))
        .ok_or(Failure::Connection)?;
    job.check()?;
    let package = text
        .package(*kind, order.url)
        .filter(|_| is_newer(&text.version, order.current))
        .ok_or(Failure::NotReady)?;

    let (part, new) = (Beside::Part.path(program), Beside::New.path(program));
    let mut file = job.create(&part)?;
    download(order.fetcher, package, &mut file, job)?;
    file.sync_all()?;
    drop(file);

    let extras = unpack(*kind, &part, &new, package, job)?;
    job.check()?;
    let mut head = Vec::new();
    File::open(&new)?.take(4096).read_to_end(&mut head)?;
    if !is_program(*kind, &head) {
        return Err(Failure::Damaged.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(program)?.permissions().mode();
        fs::set_permissions(&new, fs::Permissions::from_mode(mode & 0o777 | 0o500))?;
    }
    if (order.version_of)(&new) != Some(version_line(&text.version)) {
        job.check()?;
        return Err(Failure::WontStart.into());
    }

    let mut hold = job.hold();
    job.check()?;
    job.restarting.store(true, Ordering::SeqCst);
    (job.changed)();
    exchange(program)?;
    hold.exchanged = true;
    hold.files.clear();
    Ok(Exchanged {
        program: program.clone(),
        extras,
    })
}

fn download(
    fetcher: &dyn Fetcher,
    package: &super::Package,
    to: &mut dyn Write,
    job: &Job,
) -> Result<(), Stop> {
    let mut hash = Sha256::default();
    let mut got = 0u64;
    let mut problem = None;
    let mut reported = Instant::now();
    let whole = fetcher.download(&package.url, &mut |piece| {
        let mut take = || {
            job.check()?;
            got += piece.len() as u64;
            if got > package.size {
                return Err(Failure::Damaged.into());
            }
            hash.update(piece);
            to.write_all(piece)?;
            Ok(())
        };
        if let Err(stop) = take() {
            problem = Some(stop);
            return false;
        }
        let percent = (got * 100 / package.size) as u8;
        if percent != job.percent.load(Ordering::SeqCst) && reported.elapsed() >= REPORT_EVERY {
            reported = Instant::now();
            job.percent.store(percent, Ordering::SeqCst);
            (job.changed)();
        }
        true
    });
    match problem {
        Some(stop) => Err(stop),
        None if !whole => Err(Failure::Connection.into()),
        None if got != package.size || hash.finish() != package.sha256 => {
            Err(Failure::Damaged.into())
        }
        None => Ok(()),
    }
}

/// `file` holds the package. What came was hashed on its way; this is about
/// what is on the disk under that name: another process that updates the
/// same program (another user's) may have put its own there.
fn is_package(file: &mut File, package: &super::Package) -> io::Result<bool> {
    let mut hash = Sha256::default();
    let mut buffer = vec![0; 64 << 10];
    let mut size = 0;
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            n => {
                hash.update(&buffer[..n]);
                size += n as u64;
            }
        }
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(size == package.size && hash.finish() == package.sha256)
}

/// Makes the new program out of the package, and deletes that.
fn unpack(
    kind: Kind,
    part: &Path,
    new: &Path,
    package: &super::Package,
    job: &Job,
) -> Result<Extras, Stop> {
    #[cfg(target_os = "linux")]
    if kind == Kind::Linux {
        let mut from = File::open(part)?;
        if !is_package(&mut from, package)? {
            return Err(Failure::Damaged.into());
        }
        let mut file = job.create(new)?;
        let extras = super::unpack::unpack(io::BufReader::new(from), &mut file)?;
        file.sync_all()?;
        let _ = fs::remove_file(part);
        return Ok(extras);
    }
    let _ = kind;
    let mut hold = job.hold();
    job.check()?;
    patiently(|| remove_own(new))?;
    patiently(|| fs::rename(part, new))?;
    hold.files.push(new.to_owned());
    drop(hold);
    if !is_package(&mut patiently(|| File::open(new))?, package)? {
        return Err(Failure::Damaged.into());
    }
    Ok(Default::default())
}

#[cfg(target_os = "linux")]
use super::unpack::Extras;
/// Nothing comes with the exe.
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Clone, Default)]
struct Extras {}

/// Asks `program` for its version, by running it. `None` if it does not
/// start here (a library is missing or too old, the system forbids it), or
/// says nothing.
pub fn version_of(program: &Path) -> Option<String> {
    let mut command = Command::new(program);
    command
        .arg(VERSION_ARG)
        .env_remove("WP_LOG")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = spawn(&mut command).ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new().name("wp-version".into());
    let reading = reader.spawn(move || {
        let mut line = String::new();
        let read = (&mut out).take(200).read_to_string(&mut line);
        let _ = tx.send(read.is_ok().then_some(line));
    });
    let said = reading
        .ok()
        .and_then(|_| rx.recv_timeout(VERSION_LIMIT).ok())
        .flatten();
    if said.is_none() {
        let _ = child.kill();
    }
    let ended = child.wait().is_ok_and(|s| s.success());
    said.filter(|_| ended).map(|s| s.trim().to_owned())
}

/// Starts a program that was just written.
pub(super) fn spawn(command: &mut Command) -> io::Result<std::process::Child> {
    // What the AppImage around us told us is not true for another one.
    for name in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        if std::env::var_os("APPIMAGE").is_some() {
            command.env_remove(name);
        }
    }
    let end = Instant::now() + BUSY_LIMIT;
    loop {
        match command.spawn() {
            // Another thread was starting a process while the file was open
            // for writing, and that one has it open for a moment too.
            // On Windows it is a scanner that has it.
            Err(e)
                if (e.kind() == ErrorKind::ExecutableFileBusy
                    || cfg!(windows) && e.kind() != ErrorKind::NotFound)
                    && Instant::now() < end =>
            {
                std::thread::sleep(RETRY_EVERY);
            }
            r => return r,
        }
    }
}

// ---------------------------------------------------------------------------
// The exchange
// ---------------------------------------------------------------------------

/// Repeats what another program may be in the way of (only Windows has
/// that).
fn patiently<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let end = Instant::now() + BUSY_LIMIT;
    let settled =
        |e: &io::Error| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::AlreadyExists);
    loop {
        match f() {
            Err(e) if cfg!(windows) && !settled(&e) && Instant::now() < end => {
                std::thread::sleep(RETRY_EVERY);
            }
            r => return r,
        }
    }
}

/// Deletes a file with a name of ours. Only a plain file; nothing there is
/// fine.
fn remove_own(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {
            let gone = fs::remove_file(path);
            // Windows keeps a file that is marked read-only (the old program
            // may be: copied from a disc).
            #[cfg(windows)]
            if gone.is_err() && m.permissions().readonly() {
                let mut p = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)] // not Unix
                p.set_readonly(false);
                fs::set_permissions(path, p)?;
                return fs::remove_file(path);
            }
            gone
        }
        Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Puts [`Beside::New`] in the place of `program` and keeps that as
/// [`Beside::Old`]. After an error everything is as before.
///
/// Linux: the old one gets its second name first, and then the new one takes
/// the place in one step, so there is a whole program under the usual name at
/// every moment.
///
/// Windows does not let a file take the place of a program that runs, but
/// that one can be renamed. So there are two steps, one right after the
/// other. If the power fails just between them, the program is missing under
/// its name, and both others are there, whole, and can be started: whichever
/// the user starts takes the name again ([`repair`]).
fn exchange(program: &Path) -> io::Result<()> {
    let (new, old) = (Beside::New.path(program), Beside::Old.path(program));
    patiently(|| remove_own(&old))?;
    #[cfg(unix)]
    {
        if fs::hard_link(program, &old).is_err() {
            // A disk without links.
            let copied = fs::copy(program, &old).and_then(|_| File::open(&old)?.sync_all());
            if let Err(e) = copied {
                let _ = fs::remove_file(&old);
                return Err(e);
            }
        }
        if let Err(e) = fs::rename(&new, program) {
            let _ = fs::remove_file(&old);
            return Err(e);
        }
        sync_folder(program);
    }
    #[cfg(windows)]
    {
        patiently(|| fs::rename(program, &old))?;
        if let Err(e) = patiently(|| fs::rename(&new, program)) {
            let _ = put_back(&old, program);
            return Err(e);
        }
    }
    Ok(())
}

/// The old program takes its place again. If something holds on to it so
/// that it cannot be renamed, a copy does: the place must not stay empty.
fn put_back(old: &Path, program: &Path) -> io::Result<()> {
    patiently(|| fs::rename(old, program)).or_else(|e| {
        // (Not over a program that is there, which would be cut short if
        // this fails.)
        if !is_missing(program) {
            return Err(e);
        }
        let copied = fs::copy(old, program)
            .and_then(|_| OpenOptions::new().write(true).open(program)?.sync_all());
        if copied.is_err() {
            let _ = fs::remove_file(program);
        }
        copied
    })
}

fn is_missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// The names are on the disk, too.
#[cfg(unix)]
fn sync_folder(file: &Path) {
    if let Some(d) = file.parent().and_then(|d| File::open(d).ok()) {
        let _ = d.sync_all();
    }
}

/// A program that has been replaced. The old one is still there.
#[derive(Debug)]
pub struct Exchanged {
    /// The program.
    pub program: PathBuf,
    /// The menu entry and icons that came with it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    extras: Extras,
}

impl Exchanged {
    /// The new version does not work: the old one takes its place again.
    /// Returns where that is (if even this fails, its other name).
    pub fn undo(&self) -> PathBuf {
        let (new, old) = (
            Beside::New.path(&self.program),
            Beside::Old.path(&self.program),
        );
        if !old.is_file() {
            return self.program.clone(); // nothing to put back
        }
        #[cfg(windows)]
        let _ = remove_own(&new).and_then(|()| patiently(|| fs::rename(&self.program, &new)));
        let back = put_back(&old, &self.program);
        let _ = patiently(|| remove_own(&new));
        #[cfg(unix)]
        sync_folder(&self.program);
        if back.is_ok() {
            self.program.clone()
        } else {
            old
        }
    }

    /// The new version runs: the old one can go, and the desktop gets the
    /// new menu entry and icons (`menu`: [`Place::menu`]).
    pub fn finish(&self, menu: Option<&Path>) {
        // (On Windows the old one is this process: the new one deletes it.)
        #[cfg(unix)]
        let _ = clean_up(&self.program);
        #[cfg(target_os = "linux")]
        if let Some(share) = menu {
            update_menu(&self.program, share, &self.extras);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = menu;
    }
}

/// What an update left beside `program`: plain files with exactly the names
/// it gives.
pub fn leftovers(program: &Path) -> Vec<PathBuf> {
    let plain = |p: &PathBuf| fs::symlink_metadata(p).is_ok_and(|m| m.is_file());
    if program.file_name().is_none() {
        return Vec::new();
    }
    Beside::ALL
        .map(|b| b.path(program))
        .into_iter()
        .filter(plain)
        .collect()
}

/// Deletes them. False if one is still there.
pub fn clean_up(program: &Path) -> bool {
    // (All of them, also after a failure.)
    let failed = leftovers(program)
        .iter()
        .filter(|f| remove_own(f).is_err())
        .count();
    failed == 0
}

/// [`clean_up`] for the new version after its start, while the old one may
/// still be on its way out. On a thread of its own.
pub fn clean_up_soon(program: PathBuf) {
    let clean = move || {
        clean_up(&program);
        let old = Beside::Old.path(&program);
        let end = Instant::now() + Duration::from_secs(20);
        while remove_own(&old).is_err() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(250));
        }
    };
    let thread = std::thread::Builder::new().name("wp-cleanup".into());
    let _ = thread.spawn(clean);
}

/// The program was started under one of its names beside the usual one. If
/// nothing has the usual one (see [`exchange`]), it takes that; then this is
/// where it is, to be started again.
pub fn repair(running: &Path) -> Option<PathBuf> {
    let program = super::package::program_beside(running)?;
    if !is_missing(&program) {
        return None;
    }
    fs::rename(running, &program).ok()?;
    Some(program)
}

// ---------------------------------------------------------------------------
// The menu entry and the icons
// ---------------------------------------------------------------------------

/// The menu entry for the program at `bin`, as `packaging/linux/install.sh`
/// writes it.
#[cfg(target_os = "linux")]
fn menu_entry(template: &str, bin: &str) -> String {
    let try_exec = bin.replace('\\', "\\\\");
    // Two levels: a quoted argument inside a string value, and % codes.
    let mut exec = String::new();
    for c in bin.chars() {
        if matches!(c, '\\' | '"' | '`' | '$') {
            exec.push('\\');
        }
        exec.push(c);
    }
    let exec = exec.replace('\\', "\\\\").replace('%', "%%");
    let mut out = String::new();
    for line in template.lines() {
        if line.starts_with("Exec=") {
            out.push_str(&format!("Exec=\"{exec}\" %F"));
        } else if line.starts_with("TryExec=") {
            out.push_str(&format!("TryExec={try_exec}"));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// Brings what `install.sh` put into the menu up to date, where it differs.
/// A menu entry that is gone was deleted by the user: then nothing is done.
#[cfg(target_os = "linux")]
fn update_menu(program: &Path, share: &Path, extras: &Extras) {
    let entry = share.join("applications/winplayer.desktop");
    let Some(was) = fs::read(&entry).ok() else {
        return;
    };
    let new = extras
        .desktop
        .as_deref()
        .and_then(|d| std::str::from_utf8(d).ok())
        .zip(program.to_str())
        .map(|(d, bin)| menu_entry(d, bin).into_bytes());
    let mut changed = false;
    if let Some(new) = new.filter(|n| *n != was) {
        changed |= put(&entry, &new).is_ok();
    }
    for (px, png) in &extras.icons {
        let p = share.join(format!("icons/hicolor/{px}x{px}/apps/winplayer.png"));
        if fs::read(&p).ok().as_ref() != Some(png) {
            changed |= put(&p, png).is_ok();
        }
    }
    if changed {
        crate::uninstall::system::refresh_menu(share);
    }
}

/// Writes a file in one step, as `install.sh` does.
#[cfg(target_os = "linux")]
fn put(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".new");
    let tmp = path.with_file_name(name);
    let done = fs::write(&tmp, data).and_then(|()| fs::rename(&tmp, path));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

// ---------------------------------------------------------------------------
// This program
// ---------------------------------------------------------------------------

/// This copy of the program, if an update can replace it.
pub fn this_place() -> Option<Place> {
    let facts = crate::uninstall::system::facts();
    super::package::place(&facts, crate::uninstall::system::may_replace)
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
