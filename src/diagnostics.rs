//! Local operational events. Only an explicit, single-use request can add
//! a chat transcript and validated music arguments. Never record credentials.
use log::{Level, LevelFilter, Log, Metadata, Record};
use std::{
    cell::Cell,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Instant,
};
use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

const LIMIT: u64 = 2 * 1024 * 1024;
const FILES: [&str; 4] = [
    "DictaPet.log",
    "DictaPet.1.log",
    "DictaPet.2.log",
    "DictaPet.3.log",
];
static LOGGER: OnceLock<Journal> = OnceLock::new();
static NEXT: AtomicU32 = AtomicU32::new(1);
thread_local! {
    // Each request owns a dedicated thread with a current-thread Tokio runtime.
    static TASK: Cell<Option<(u64, Instant)>> = const { Cell::new(None) };
}

pub fn start_task() -> u64 {
    let id =
        (u64::from(std::process::id()) << 32) | u64::from(NEXT.fetch_add(1, Ordering::Relaxed));
    attach(id);
    id
}

pub fn attach(id: u64) {
    TASK.set(Some((id, Instant::now())));
}

// Only called for the single chat the user selected. JSON escapes line breaks.
pub fn detail(field: &'static str, value: &(impl serde::Serialize + ?Sized), key: &str) {
    let Ok(json) = serde_json::to_string(value) else {
        return;
    };
    let encoded_key = serde_json::to_string(key).unwrap_or_default();
    let needle = encoded_key
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or_default();
    if json.len() > 8192
        || needle.is_empty()
        || json.contains(needle)
        || json.to_ascii_lowercase().contains("sk-")
    {
        log::info!("chat detail {field}=omitted");
    } else {
        log::info!("chat detail {field}={json}");
    }
}

pub fn init() {
    let Some(journal) = crate::store::log_dirs().find_map(|dir| Journal::open(dir).ok()) else {
        return;
    };
    if log::set_logger(LOGGER.get_or_init(|| journal)).is_err() {
        return;
    }
    log::set_max_level(LevelFilter::Info);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The panic payload and the build path can contain private data.
        if let Some(location) = info.location() {
            let file = Path::new(location.file()).file_name().unwrap_or_default();
            log::error!("panic file={file:?} line={}", location.line());
        } else {
            log::error!("panic");
        }
        previous(info);
    }));
}

pub fn open_folder(owner: windows_sys::Win32::Foundation::HWND) -> bool {
    use std::{os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let Some(journal) = LOGGER.get() else {
        return false;
    };
    if !journal.dir.is_dir() {
        return false;
    }
    let dir: Vec<u16> = journal.dir.as_os_str().encode_wide().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            owner,
            crate::draw::wide("open").as_ptr(),
            dir.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    result as isize > 32
}

struct Journal {
    dir: PathBuf,
}

impl Journal {
    fn open(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let journal = Self { dir };
        let _lock = journal.lock()?;
        journal.current()?;
        Ok(journal)
    }

    // Use a separate lock across the GUI, capture child, demo and self-check.
    // Closing this handle releases the lock, including on early return.
    fn lock(&self) -> io::Result<File> {
        let guard = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(self.dir.join("write.lock"))?;
        // A stuck writer must not stall recording, UI or cancellation.
        let start = Instant::now();
        loop {
            match guard.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if start.elapsed().as_millis() < 25 => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(guard)
    }

    fn current(&self) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(FILES[0]))
    }

    fn append(&self, line: &[u8], limit: u64) -> io::Result<()> {
        let _lock = self.lock()?;
        let mut file = self.current()?;
        if file.metadata()?.len().saturating_add(line.len() as u64) > limit {
            drop(file);
            for pair in FILES.windows(2).rev() {
                match fs::rename(self.dir.join(pair[0]), self.dir.join(pair[1])) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
            file = self.current()?;
        }
        file.write_all(line)
    }
}

impl Log for Journal {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        // In particular, never forward network library logs.
        meta.level() <= Level::Info
            && matches!(
                meta.target().split("::").next(),
                Some("DictaPet" | "dictapet_rust")
            )
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let mut t = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut t) };
        let task = TASK.get().map_or_else(String::new, |(id, start)| {
            format!(" task={id:x} elapsed_ms={}", start.elapsed().as_millis())
        });
        let line = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {:5} pid={}{} {} {}\n",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            t.wMilliseconds,
            record.level(),
            std::process::id(),
            task,
            record.target(),
            record.args()
        );
        // Disk full, locked archives or permission changes must not fail the task.
        let _ = self.append(line.as_bytes(), LIMIT);
    }

    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(label: &str) -> PathBuf {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!(
                "dictapet-logs-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn rotation_keeps_only_recent_complete_records() {
        let dir = test_dir("rotation");
        let journal = Journal::open(dir.clone()).unwrap();
        for n in 0..10 {
            journal.append(format!("{n}\n").as_bytes(), 4).unwrap();
        }
        for (file, expected) in FILES.iter().zip(["8\n9\n", "6\n7\n", "4\n5\n", "2\n3\n"]) {
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), expected);
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), FILES.len() + 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locked_or_missing_files_do_not_block_or_panic() {
        let dir = test_dir("busy");
        let journal = Journal::open(dir.clone()).unwrap();
        let guard = journal.lock().unwrap();
        assert!(journal.append(b"busy", LIMIT).is_err());
        drop(guard);
        journal.append(b"ok", LIMIT).unwrap();
        assert_eq!(fs::read(dir.join(FILES[0])).unwrap(), b"ok");
        fs::remove_dir_all(dir).unwrap();
        journal.log(
            &Record::builder()
                .target("DictaPet")
                .args(format_args!("no disk"))
                .build(),
        );
    }

    #[test]
    fn only_our_own_events_get_task_ids_and_reach_disk() {
        let dir = test_dir("filter");
        let journal = Journal::open(dir.clone()).unwrap();
        let id = start_task();
        for target in [
            "reqwest::connect",
            "DictaPetFake",
            "dictapet_rust::chat",
            "DictaPet::app",
        ] {
            journal.log(
                &Record::builder()
                    .target(target)
                    .level(Level::Info)
                    .args(format_args!("test_event"))
                    .build(),
            );
        }
        let data = fs::read_to_string(dir.join(FILES[0])).unwrap();
        assert_eq!(data.lines().count(), 2);
        assert!(
            data.lines()
                .all(|l| l.contains(&format!("task={id:x} elapsed_ms=")))
        );
        assert!(data.contains("dictapet_rust::chat") && data.contains("DictaPet::app"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn music_ack_and_confirmation_are_separate_and_private() {
        use dictapet_rust::tools::{MusicAction, Preferences};
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        let dir = test_dir("music");
        let id = start_task();
        log::set_logger(LOGGER.get_or_init(|| Journal::open(dir.clone()).unwrap())).unwrap();
        log::set_max_level(LevelFilter::Info);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let prefs = Preferences {
            enabled: true,
            lxmusic: true,
            port: listener.local_addr().unwrap().port().try_into().unwrap(),
            ..Default::default()
        };
        let server = tokio::spawn(async move {
            for state in [
                "playing", "OK", "paused", "playing", "OK", "playing", "playing", "playing",
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut input = [0; 1024];
                let count = socket.read(&mut input).await.unwrap();
                let body = if state == "OK" {
                    assert!(input[..count].starts_with(b"GET /pause "));
                    state.into()
                } else {
                    assert!(input[..count].starts_with(b"GET /status?"));
                    serde_json::json!({
                        "status": state, "name":"private-title", "singer":"private-singer",
                        "albumName":"private-album","duration":120,"progress":30,
                        "volume":36, "mute":false, "collect":false
                    })
                    .to_string()
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let (cancel, _receiver) = tokio::sync::watch::channel(());
        let pause =
            || crate::lxmusic::execute(vec![MusicAction::Pause {}], prefs, &cancel, |_, _, _| {});
        assert!(pause().await.is_ok());
        assert!(pause().await.is_err());
        tokio::time::timeout(std::time::Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
        detail("asr", "第一行\n第二行", "unused-key");
        detail("asr", "sk-example", "unused-key");
        detail("model", "含有private-\"密码\"", "private-\"密码\"");
        detail("plan", &"A".repeat(8192), "unused-key");
        let data = fs::read_to_string(dir.join(FILES[0])).unwrap();
        let events: Vec<_> = data
            .lines()
            .filter(|l| l.contains(&format!(" task={id:x} ")))
            .collect();
        assert_eq!(
            events
                .iter()
                .filter(|l| l.contains("lx acknowledged control=Pause"))
                .count(),
            2
        );
        assert!(
            events
                .iter()
                .any(|l| l.contains("lx confirmed control=Pause"))
        );
        assert!(
            events
                .iter()
                .any(|l| l.contains("lx unconfirmed control=Pause"))
        );
        assert!(!data.contains("private-"));
        assert!(!data.contains("sk-example"));
        assert!(data.contains(r#"chat detail asr="第一行\n第二行""#));
        assert_eq!(
            events
                .iter()
                .filter(|l| l.contains("chat detail") && l.ends_with("=omitted"))
                .count(),
            3
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
