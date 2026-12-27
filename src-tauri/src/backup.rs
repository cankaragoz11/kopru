//! Photo backup: copies photos and videos a phone has and this PC has not
//! copied yet into Pictures\Köprü\<phone>\<YYYY-MM>. It only ever copies;
//! nothing is deleted on either side.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::Emitter;
use tokio_util::sync::CancellationToken;

use crate::adb::{sync::SyncConn, AdbError};
use crate::device::{Caps, Device};
use crate::files::{self, MediaItem};
use crate::settings::BackupPhone;
use crate::transfer::Progress;
use crate::AppState;

const CAMERA_ROOTS: [&str; 3] = ["/sdcard/DCIM", "/sdcard/Pictures", "/sdcard/Movies"];
const APP_ROOTS: [&str; 2] = [
    "/sdcard/Android/media/com.whatsapp/WhatsApp/Media",
    "/sdcard/Android/media/org.telegram.messenger/Telegram",
];
/// While a phone stays connected, look for new photos this often.
const EVERY: Duration = Duration::from_secs(15 * 60);
/// Never fill the PC's disk completely.
const KEEP_FREE: u64 = 1 << 30;
const SAVE_EVERY: usize = 25;

/// What has been copied from one phone: path on the phone -> size and time.
/// A photo the user deletes from the PC stays in here, so it is not brought
/// back again and again.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Index {
    pub files: HashMap<String, (u64, i64)>,
    /// When the phone was last checked to the end (Unix seconds).
    pub last: i64,
}

impl Index {
    pub fn load(file: &Path) -> Self {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, file: &Path) -> Result<(), String> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = file.with_extension("json.tmp");
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, file).map_err(|e| e.to_string())
    }

    /// The photos that still have to be copied.
    pub fn missing(&self, all: Vec<MediaItem>) -> Vec<MediaItem> {
        all.into_iter()
            .filter(|m| self.files.get(&m.path) != Some(&(m.size, m.mtime)))
            .collect()
    }
}

/// "2026-12" for the month a photo was taken in, PC time.
pub fn month_of(mtime: i64) -> Option<String> {
    if mtime <= 0 {
        return None;
    }
    let t = time::OffsetDateTime::from_unix_timestamp(mtime).ok()?;
    let t = time::UtcOffset::local_offset_at(t)
        .map(|o| t.to_offset(o))
        .unwrap_or(t);
    Some(format!("{:04}-{:02}", t.year(), u8::from(t.month())))
}

/// Progress of a backup; the app shows it as a transfer.
pub trait Report {
    fn file(&mut self, name: &str);
    fn add(&mut self, bytes: u64);
    fn file_done(&mut self);
}

impl Report for Progress {
    fn file(&mut self, name: &str) {
        Progress::file(self, name)
    }
    fn add(&mut self, bytes: u64) {
        Progress::add(self, bytes)
    }
    fn file_done(&mut self) {
        Progress::file_done(self)
    }
}

/// The same photo is already on the PC, for example because the list of
/// copied files was lost.
fn already_there(local: &Path, m: &MediaItem) -> bool {
    let Ok(meta) = std::fs::metadata(local) else {
        return false;
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // FAT disks keep times in steps of two seconds.
    meta.is_file() && meta.len() == m.size && (m.mtime <= 0 || (mtime - m.mtime).abs() <= 2)
}

/// Copies `todo` into `root` and records every finished file. A file that
/// cannot be read is skipped and tried again next time. Returns how many
/// files were skipped.
#[allow(clippy::too_many_arguments)]
pub async fn copy(
    serial: &str,
    caps: Caps,
    todo: &[MediaItem],
    root: &Path,
    index: &mut Index,
    index_file: &Path,
    report: &mut impl Report,
    cancel: &CancellationToken,
) -> Result<u32, String> {
    let mut s = SyncConn::open(serial, caps.sync_v2)
        .await
        .map_err(files::err)?;
    let mut failed = 0;
    let mut unsaved = 0;
    let mut result = Ok(());
    for m in todo {
        if cancel.is_cancelled() {
            result = Err("cancelled".to_string());
            break;
        }
        report.file(&m.name);
        let dir = match month_of(m.mtime) {
            Some(month) => root.join(month),
            None => root.to_path_buf(),
        };
        let name = files::windows_name(&m.name);
        if already_there(&dir.join(&name), m) {
            report.add(m.size);
        } else {
            if let Err(e) = std::fs::create_dir_all(&dir) {
                result = Err(e.to_string());
                break;
            }
            let local = files::free_local(&dir, &name);
            let mut last = 0u64;
            let got = files::recv_file(
                &mut s,
                &m.path,
                &local,
                m.mtime,
                |n| {
                    report.add(n - last);
                    last = n;
                },
                cancel,
            )
            .await;
            match got {
                Ok(()) => {}
                Err(AdbError::Fail(_)) => {
                    // Gone or not readable. The connection is out of sync now.
                    failed += 1;
                    match SyncConn::open(serial, caps.sync_v2).await {
                        Ok(fresh) => s = fresh,
                        Err(e) => {
                            result = Err(files::err(e));
                            break;
                        }
                    }
                    continue;
                }
                Err(e) => {
                    result = Err(files::err(e));
                    break;
                }
            }
        }
        index.files.insert(m.path.clone(), (m.size, m.mtime));
        report.file_done();
        unsaved += 1;
        if unsaved >= SAVE_EVERY {
            unsaved = 0;
            index.save(index_file)?;
        }
    }
    index.save(index_file)?;
    result.map(|_| failed)
}

/// Free bytes on the disk that holds `path` (which may not exist yet).
fn free_space(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                dir: *const u16,
                available: *mut u64,
                total: *mut u64,
                free: *mut u64,
            ) -> i32;
        }
        let dir = path.ancestors().find(|p| p.is_dir())?;
        let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
        if wide.last() != Some(&(b'\\' as u16)) {
            wide.push(b'\\' as u16);
        }
        wide.push(0);
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: a NUL-terminated path and three valid out-pointers.
        let ok =
            unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
        (ok != 0).then_some(available)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

// ---------------------------------------------------------------- app side

#[derive(Default)]
pub struct Backups {
    /// Phones being backed up now.
    running: Mutex<HashSet<String>>,
    /// Stopped by the user: leave them alone until they connect again.
    stopped: Mutex<HashSet<String>>,
}

struct Running(Arc<AppState>, String);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.backups.running.lock().unwrap().remove(&self.1);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    /// Runs by itself when the phone connects.
    on: bool,
    /// WhatsApp and Telegram pictures too.
    apps: bool,
    folder: String,
    copied: usize,
    last: i64,
    running: bool,
}

fn index_file(state: &AppState, id: &str) -> PathBuf {
    use tauri::Manager;
    state
        .app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| state.cache_dir.clone())
        .join("backup")
        .join(format!("{id}.json"))
}

async fn device(state: &AppState, serial: &str) -> Result<Device, String> {
    state
        .devices
        .get(serial)
        .await
        .filter(|d| d.ready)
        .ok_or_else(|| "DEVICE_NOT_READY".into())
}

/// The stored choice for a phone, or a new one with its own folder.
fn entry(state: &AppState, d: &Device) -> BackupPhone {
    let known = state.settings.lock().unwrap().backups.clone();
    let id = d.backup_id();
    if let Some(b) = known.iter().find(|b| b.id == id) {
        return b.clone();
    }
    let name = files::windows_name(d.name.as_deref().unwrap_or(&d.model));
    let name = if name == "_" { "Android".into() } else { name };
    let taken = |n: &str| known.iter().any(|b| b.folder.eq_ignore_ascii_case(n));
    let folder = std::iter::once(name.clone())
        .chain((2..).map(|n| format!("{name} ({n})")))
        .find(|n| !taken(n))
        .unwrap_or(name);
    BackupPhone {
        id,
        folder,
        on: false,
        apps: false,
    }
}

fn store(state: &AppState, b: BackupPhone) -> Result<(), String> {
    let mut s = state.settings.lock().unwrap();
    match s.backups.iter_mut().find(|x| x.id == b.id) {
        Some(x) => *x = b,
        None => s.backups.push(b),
    }
    s.save(&state.app)
}

pub async fn info(state: &AppState, serial: &str) -> Result<BackupInfo, String> {
    let b = entry(state, &device(state, serial).await?);
    let index = Index::load(&index_file(state, &b.id));
    Ok(BackupInfo {
        on: b.on,
        apps: b.apps,
        folder: state
            .pictures_dir()
            .join(&b.folder)
            .to_string_lossy()
            .into_owned(),
        copied: index.files.len(),
        last: index.last,
        running: state.backups.running.lock().unwrap().contains(&b.id),
    })
}

pub async fn set(
    state: &Arc<AppState>,
    serial: &str,
    on: bool,
    apps: bool,
) -> Result<BackupInfo, String> {
    let mut b = entry(state, &device(state, serial).await?);
    let start = on && (!b.on || (apps && !b.apps));
    b.on = on;
    b.apps = apps;
    store(state, b)?;
    if start {
        state.backups.stopped.lock().unwrap().remove(serial);
        let (state, serial) = (state.clone(), serial.to_string());
        tauri::async_runtime::spawn(async move {
            let _ = run(&state, &serial).await;
        });
    }
    info(state, serial).await
}

/// Looks for new photos and starts copying them in the background.
/// Returns how many there are.
pub async fn run(state: &Arc<AppState>, serial: &str) -> Result<usize, String> {
    let caps = state.devices.caps(serial).await?;
    let b = entry(state, &device(state, serial).await?);
    if !state.backups.running.lock().unwrap().insert(b.id.clone()) {
        return Err("BACKUP_RUNNING".into());
    }
    let guard = Running(state.clone(), b.id.clone());

    let mut roots = CAMERA_ROOTS.to_vec();
    if b.apps {
        roots.extend(APP_ROOTS);
    }
    let all = files::media_in(serial, caps, &roots).await?;
    let root = state.pictures_dir().join(&b.folder);
    let file = index_file(state, &b.id);
    let mut index = Index::load(&file);
    if !root.is_dir() {
        // The whole folder is gone: this is a new start, not a clean-up.
        index = Index::default();
    }
    let todo = index.missing(all);
    let count = todo.len();
    let need: u64 = todo.iter().map(|m| m.size).sum();
    if count == 0 {
        index.last = now();
        index.save(&file)?;
        let _ = state.app.emit("backup", serial);
        return Ok(0);
    }
    if free_space(&root).is_some_and(|free| free < need.saturating_add(KEEP_FREE)) {
        return Err("No space left on the PC".into());
    }
    store(state, b)?;
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;

    let mut p = state.transfers.start(
        &state.app,
        "backup",
        serial,
        format!("{count} items"),
        root.to_string_lossy().into_owned(),
    );
    p.plan(count as u32, need);
    let (state, serial) = (state.clone(), serial.to_string());
    tauri::async_runtime::spawn(async move {
        let cancel = p.cancel.clone();
        let res = copy(
            &serial, caps, &todo, &root, &mut index, &file, &mut p, &cancel,
        )
        .await;
        let res = match res {
            Ok(0) => {
                index.last = now();
                index
                    .save(&file)
                    .map(|_| vec![root.to_string_lossy().into_owned()])
            }
            Ok(n) => Err(format!("BACKUP_PARTIAL: {n}")),
            Err(e) => Err(e),
        };
        if cancel.is_cancelled() {
            state.backups.stopped.lock().unwrap().insert(serial.clone());
        }
        drop(guard);
        let _ = p.finish(res);
        let _ = state.app.emit("backup", &serial);
    });
    Ok(count)
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// Backs up phones that have it switched on: when they connect, and now and
/// then while they stay connected.
pub fn spawn_watcher(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        // Phone -> its connection and the last look at it.
        let mut last: HashMap<String, (Option<Instant>, Instant)> = HashMap::new();
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let ready: Vec<Device> = state
                .devices
                .list()
                .await
                .into_iter()
                .filter(|d| d.ready && d.state == "device")
                .collect();
            for d in ready {
                if last
                    .get(&d.serial)
                    .is_some_and(|(since, _)| *since != d.since)
                {
                    last.remove(&d.serial);
                    state.backups.stopped.lock().unwrap().remove(&d.serial);
                }
                if !due(last.get(&d.serial).map(|(_, t)| t.elapsed()))
                    || !entry(&state, &d).on
                    || state.backups.stopped.lock().unwrap().contains(&d.serial)
                    || low_battery(&d)
                {
                    continue;
                }
                last.insert(d.serial.clone(), (d.since, Instant::now()));
                if let Err(e) = run(&state, &d.serial).await {
                    eprintln!("photo backup: {e}");
                    if e.starts_with("No space") {
                        let _ = state.app.emit("backup-error", e);
                    }
                }
            }
        }
    });
}

fn due(since: Option<Duration>) -> bool {
    since.is_none_or(|t| t >= EVERY)
}

/// A nearly empty phone should not spend its last minutes copying videos.
fn low_battery(d: &Device) -> bool {
    d.battery.is_some_and(|b| b < 15) && d.charging != Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(path: &str, size: u64, mtime: i64) -> MediaItem {
        MediaItem {
            path: path.into(),
            name: files::base_name(path).into(),
            size,
            mtime,
            kind: "image",
            album: "Camera".into(),
        }
    }

    #[test]
    fn only_new_or_changed_photos_are_missing() {
        let mut index = Index::default();
        index.files.insert("/a.jpg".into(), (10, 100));
        index.files.insert("/b.jpg".into(), (10, 100));
        let left = index.missing(vec![
            photo("/a.jpg", 10, 100),
            photo("/b.jpg", 12, 160), // edited on the phone
            photo("/c.jpg", 5, 90),
        ]);
        let names: Vec<_> = left.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(names, ["/b.jpg", "/c.jpg"]);
    }

    #[test]
    fn index_survives_a_round_trip_and_a_broken_file() {
        let dir = std::env::temp_dir().join(format!("kopru-index-{}", std::process::id()));
        let file = dir.join("x.json");
        let mut index = Index::default();
        index.files.insert("/sdcard/ğ.jpg".into(), (1, 2));
        index.last = 7;
        index.save(&file).unwrap();
        let back = Index::load(&file);
        assert_eq!(back.files, index.files);
        assert_eq!(back.last, 7);
        std::fs::write(&file, "{ not json").unwrap();
        assert!(Index::load(&file).files.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn months() {
        assert_eq!(month_of(0), None);
        // The middle of a month is the same month in every time zone.
        assert_eq!(month_of(1_781_524_800).as_deref(), Some("2026-06"));
    }

    #[test]
    fn a_photo_that_is_already_on_the_pc_is_recognised() {
        let dir = std::env::temp_dir().join(format!("kopru-there-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.jpg");
        std::fs::write(&f, [1u8; 10]).unwrap();
        let t = std::time::UNIX_EPOCH + Duration::from_secs(1_781_524_801);
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(t)
            .unwrap();
        assert!(already_there(&f, &photo("/a.jpg", 10, 1_781_524_800)));
        assert!(!already_there(&f, &photo("/a.jpg", 11, 1_781_524_800)));
        assert!(!already_there(&f, &photo("/a.jpg", 10, 1_781_520_000)));
        assert!(!already_there(&dir.join("b.jpg"), &photo("/b.jpg", 10, 0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runs_on_connect_and_then_now_and_then() {
        assert!(due(None));
        assert!(!due(Some(Duration::from_secs(60))));
        assert!(due(Some(EVERY)));
        let mut d = Device {
            battery: Some(9),
            ..Default::default()
        };
        assert!(low_battery(&d));
        d.charging = Some(true);
        assert!(!low_battery(&d));
    }

    #[cfg(windows)]
    #[test]
    fn free_space_works_for_a_folder_that_does_not_exist_yet() {
        let p = std::env::temp_dir().join("kopru-none").join("deeper");
        assert!(free_space(&p).unwrap() > 0);
    }
}
