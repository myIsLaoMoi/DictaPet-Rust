use crate::draw::wide;
use dictapet_rust::{
    Language,
    chat::{DEFAULT_PROMPT, Voice},
};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Security::Credentials::*,
    System::{DataExchange::*, Memory::*},
};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
    types::{FromRegValue, ToRegValue},
};

struct SettingsLocation {
    registry: &'static str,
    local: &'static str,
    portable: &'static str,
}
const CURRENT: SettingsLocation = SettingsLocation {
    registry: r"Software\DictaPet",
    local: "DictaPet",
    portable: "DictaPet.data",
};
// v1–v6 used these identifiers. Only read them when the new setting is absent.
const LEGACY: SettingsLocation = SettingsLocation {
    registry: r"Software\VoicePet\Rust",
    local: r"VoicePet\Rust",
    portable: "VoicePet.data",
};
// Per-user settings only. Credentials never use this fallback.
fn local_file(location: &SettingsLocation, name: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    dir.is_absolute()
        .then(|| dir.join(location.local).join(format!("{name}.json")))
}
fn portable_file(location: &SettingsLocation, name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let profile = PathBuf::from(std::env::var_os("USERPROFILE")?);
    Some(
        exe.parent()?
            .join(location.portable)
            .join(profile.file_name()?)
            .join(format!("{name}.json")),
    )
}
fn settings_files(location: &SettingsLocation, name: &str) -> impl Iterator<Item = PathBuf> {
    [local_file(location, name), portable_file(location, name)]
        .into_iter()
        .flatten()
}
pub fn log_dirs() -> impl Iterator<Item = PathBuf> {
    settings_files(&CURRENT, "Settings").map(|path| path.with_file_name("logs"))
}
fn read_number<T: FromRegValue + std::str::FromStr>(name: &str) -> io::Result<T> {
    fallback_if_missing(read_at(&CURRENT, name), || read_at(&LEGACY, name))
}
fn fallback_if_missing<T>(
    current: io::Result<T>,
    legacy: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    match current {
        Err(e) if e.kind() == io::ErrorKind::NotFound => legacy(),
        other => other,
    }
}
fn read_at<T: FromRegValue + std::str::FromStr>(
    location: &SettingsLocation,
    name: &str,
) -> io::Result<T> {
    if let Some(file) = settings_files(location, name).find(|p| p.exists()) {
        return fs::read_to_string(file)?
            .trim()
            .parse()
            .map_err(|_| io::ErrorKind::InvalidData.into());
    }
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(location.registry, KEY_QUERY_VALUE)?
        .get_value(name)
}
fn write_registry<T: FromRegValue + ToRegValue + PartialEq>(
    name: &str,
    value: &T,
) -> io::Result<()> {
    let (k, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey_with_flags(CURRENT.registry, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
    k.set_value(name, value)?;
    if k.get_value::<T, _>(name)? != *value {
        return Err(io::Error::other("注册表回读不一致"));
    }
    Ok(())
}
fn write_number<T: FromRegValue + ToRegValue + PartialEq + std::fmt::Display>(
    name: &str,
    value: T,
) -> io::Result<()> {
    // Use the same priority as read_number once a fallback has been created.
    if let Some(file) = settings_files(&CURRENT, name).find(|p| p.exists()) {
        return write_local_file(&file, &value);
    }
    let Err(reg) = write_registry(name, &value) else {
        return Ok(());
    };
    let mut errors = format!("注册表{}", short_error(&reg));
    for file in settings_files(&CURRENT, name) {
        match write_local_file(&file, &value) {
            Ok(()) => return Ok(()),
            Err(e) => errors.push_str(&format!("，文件{}", short_error(&e))),
        }
    }
    Err(io::Error::other(errors))
}
fn write_local_file(file: &std::path::Path, value: impl std::fmt::Display) -> io::Result<()> {
    let temp = file.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        fs::create_dir_all(file.parent().unwrap())?;
        let data = value.to_string();
        fs::write(&temp, &data)?;
        fs::rename(&temp, file)?;
        if fs::read_to_string(file)? != data {
            return Err(io::Error::other("文件回读不一致"));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
pub fn short_error(e: &io::Error) -> String {
    if let Some(code) = e.raw_os_error() {
        format!("错误 {code}")
    } else {
        e.to_string()
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Speech,
    Screenshot,
    Document,
}
impl Kind {
    pub const ALL: [Self; 3] = [Self::Speech, Self::Screenshot, Self::Document];
    pub fn label(self) -> &'static str {
        match self {
            Self::Speech => "语音识别",
            Self::Screenshot => "截图识别",
            Self::Document => "文件识别",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub modifiers: u32,
    pub key: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatPrefs {
    pub enabled: bool,
    pub shortcut: Option<Shortcut>,
    pub voice: Voice,
    pub style: String,
    pub tools: dictapet_rust::tools::Preferences,
}
impl Default for ChatPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            shortcut: Shortcut::new(3, b'J' as u32),
            voice: Voice::Stella,
            style: String::new(),
            tools: Default::default(),
        }
    }
}

impl ChatPrefs {
    pub fn active_key(&self) -> Option<Shortcut> {
        self.shortcut.filter(|_| self.enabled)
    }

    fn read(file: &std::path::Path) -> io::Result<Self> {
        if file.metadata()?.len() > 8192 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let prefs: Self = serde_json::from_slice(&fs::read(file)?)?;
        if prefs
            .shortcut
            .is_some_and(|s| Shortcut::new(s.modifiers, s.key).is_none())
            || prefs.style.encode_utf16().count() > 160
            || prefs.style.contains(['\0', '\n', '\r'])
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(prefs)
    }

    pub fn load() -> Self {
        settings_files(&CURRENT, "Chat")
            .find(|p| p.exists())
            .and_then(|p| {
                Self::read(&p)
                    .inspect_err(|e| {
                        log::warn!(
                            "settings chat_load_failed using_defaults kind={:?}",
                            e.kind()
                        )
                    })
                    .ok()
            })
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        if let Some(file) = settings_files(&CURRENT, "Chat").find(|p| p.exists()) {
            return write_local_file(&file, &json);
        }
        let mut error = io::ErrorKind::NotFound.into();
        for file in settings_files(&CURRENT, "Chat") {
            match write_local_file(&file, &json) {
                Ok(()) => return Ok(()),
                Err(e) => error = e,
            }
        }
        Err(error)
    }
}

fn prompt_paths() -> impl Iterator<Item = PathBuf> {
    settings_files(&CURRENT, "Chat").map(|p| p.with_file_name("prompts").join("chat.txt"))
}
fn read_prompt(path: &std::path::Path) -> Option<String> {
    if path.metadata().ok()?.len() > 16_384 {
        return None;
    }
    let contents = fs::read_to_string(path).ok()?;
    let prompt = contents.trim_start_matches('\u{feff}').trim();
    (!prompt.is_empty() && !prompt.contains('\0')).then(|| prompt.to_owned())
}
pub fn chat_prompt() -> String {
    prompt_paths()
        .find(|p| p.exists())
        .and_then(|p| {
            let prompt = read_prompt(&p);
            if prompt.is_none() {
                log::warn!("prompt invalid using_default");
            }
            prompt
        })
        .unwrap_or_else(|| DEFAULT_PROMPT.into())
}
fn create_prompt(path: &std::path::Path) -> io::Result<()> {
    use std::io::Write;
    fs::create_dir_all(path.parent().unwrap())?;
    match fs::File::create_new(path) {
        Ok(mut file) => file.write_all(DEFAULT_PROMPT.as_bytes()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}
pub fn edit_prompt() -> io::Result<()> {
    let path = if let Some(path) = prompt_paths().find(|p| p.exists()) {
        path
    } else {
        let mut created = Err(io::ErrorKind::NotFound.into());
        for path in prompt_paths() {
            created = create_prompt(&path).map(|_| path);
            if created.is_ok() {
                break;
            }
        }
        created?
    };
    let windows = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    std::process::Command::new(PathBuf::from(windows).join("System32").join("notepad.exe"))
        .arg(path)
        .spawn()?;
    Ok(())
}
impl Shortcut {
    pub const DEFAULT: Self = Self {
        modifiers: 2,
        key: b'T' as u32,
    };
    pub fn new(modifiers: u32, key: u32) -> Option<Self> {
        (matches!(key, 48..=57 | 65..=90 | 112..=135)
            && modifiers <= 7
            && (modifiers & 3 != 0 || key >= 112))
            .then_some(Self { modifiers, key })
    }
    pub fn label(self) -> String {
        let mut out = String::new();
        for (flag, name) in [(2, "Ctrl+"), (1, "Alt+"), (4, "Shift+")] {
            if self.modifiers & flag != 0 {
                out.push_str(name);
            }
        }
        if self.key >= 112 {
            out.push_str(&format!("F{}", self.key - 111));
        } else {
            out.push(self.key as u8 as char);
        }
        out
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Prefs {
    pub size: usize,
    pub pin: bool,
    pub auto: [bool; 3],
    pub erase: bool,
    pub autostart: bool,
    pub translation: [bool; 3],
    pub language: Language,
    pub shortcut: Option<Shortcut>,
    pub file_shortcut: bool,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            size: 1,
            pin: true,
            auto: [false; 3],
            erase: true,
            autostart: false,
            translation: [false, true, true],
            language: Language::default(),
            shortcut: Some(Shortcut::DEFAULT),
            file_shortcut: false,
        }
    }
}
impl Prefs {
    pub fn shortcut_kind(self) -> Kind {
        if self.file_shortcut {
            Kind::Document
        } else {
            Kind::Screenshot
        }
    }
    pub fn auto_copy(self, kind: Kind) -> bool {
        self.auto[kind as usize]
    }
    pub fn shows_translation(self, kind: Kind) -> bool {
        self.translation[kind as usize]
    }
    pub fn toggle_auto(&mut self, kind: Kind) {
        self.auto[kind as usize] ^= true;
    }
    pub fn toggle_translation(&mut self, kind: Kind) {
        self.translation[kind as usize] ^= true;
    }
    fn bits(self) -> u32 {
        // Zero in all new fields preserves v10 settings and supplies OCR defaults.
        let shortcut = match self.shortcut {
            Some(Shortcut::DEFAULT) => 0,
            None => 1,
            Some(s) => s.key | (s.modifiers << 8),
        };

        self.size as u32
            | (self.pin as u32) << 2
            | (self.auto[0] as u32) << 3
            | (self.erase as u32) << 4
            | (self.translation[0] as u32) << 5
            | self.language.index() << 6
            | (self.auto[1] as u32) << 10
            | (self.auto[2] as u32) << 11
            | (!self.translation[1] as u32) << 12
            | (!self.translation[2] as u32) << 13
            | (self.file_shortcut as u32) << 14
            | shortcut << 15
    }
    fn decode(bits: u32) -> Self {
        let Some(language) = Language::from_index((bits >> 6) & 15) else {
            return Self::default();
        };
        if bits & 3 == 3 {
            return Self::default();
        }
        Self {
            size: (bits & 3) as usize,
            pin: bits & 4 != 0,
            auto: [bits & 8 != 0, bits & 1024 != 0, bits & 2048 != 0],
            erase: bits & 16 != 0,
            autostart: false,
            translation: [bits & 32 != 0, bits & 4096 == 0, bits & 8192 == 0],
            language,
            file_shortcut: bits & 16384 != 0,
            shortcut: match bits >> 15 {
                0 => Some(Shortcut::DEFAULT),
                s => Shortcut::new(s >> 8, s & 255),
            },
        }
    }
    pub fn load() -> Self {
        read_number("Settings")
            .inspect_err(|e| {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("settings load_failed using_defaults kind={:?}", e.kind());
                }
            })
            .map(Self::decode)
            .unwrap_or_default()
    }
    pub fn save(self) -> io::Result<()> {
        write_number("Settings", self.bits())
    }
}
pub fn position() -> Option<(i32, i32)> {
    let p: u64 = read_number("Position").ok()?;
    Some(((p >> 32) as i32, p as i32))
}
pub fn save_position(x: i32, y: i32) {
    if let Err(e) = write_number("Position", ((x as u64) << 32) | (y as u32 as u64)) {
        log::warn!("settings position_save_failed kind={:?}", e.kind());
    }
}
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Key {
    #[default]
    Pending,
    Demo,
    Missing,
    Stored,
    Env,
    Failed,
}
impl Key {
    pub fn ready(self) -> bool {
        matches!(self, Self::Demo | Self::Stored | Self::Env)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Demo => "离线演示不会读取或更改密钥",
            Self::Stored => "已保存到 Windows 凭据管理器",
            Self::Env => "来自环境变量 DEEPSEEK_API_KEY",
            Self::Failed => "凭据管理器不可用，请稍后重试",
            Self::Missing => "尚未配置，请粘贴你的 API Key",
            Self::Pending => "正在检查本机凭据…",
        }
    }
    pub fn check() -> Self {
        resolve().map(|p| p.0).unwrap_or(Self::Failed)
    }
}
// New writes use the first target. Keep older entries available for upgrades
// and for the user's explicit "clear local key" action.
const TARGETS: [&str; 3] = [
    "DictaPet.DeepSeek",
    "VoicePet.DeepSeek",
    "DeepSeek API Key@VoicePet.DeepSeek",
];
const ACCOUNT: &str = "DeepSeek API Key";
struct Entry(*mut CREDENTIALW);
impl Drop for Entry {
    fn drop(&mut self) {
        unsafe { CredFree(self.0.cast()) }
    }
}
fn read(target: &str) -> io::Result<Option<String>> {
    let mut ptr = null_mut();
    // CredRead owns the returned allocation until CredFree. Check account and length before decoding bytes.
    unsafe {
        if CredReadW(wide(target).as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                return Ok(None);
            }
            return Err(e);
        }
        let entry = Entry(ptr);
        let c = entry.0.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        if c.UserName.is_null()
            || !wide(ACCOUNT)
                .into_iter()
                .enumerate()
                .all(|(i, ch)| *c.UserName.add(i) == ch)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let n = c.CredentialBlobSize as usize;
        if n == 0 {
            return Ok(Some(String::new()));
        }
        if n > 2560 || !n.is_multiple_of(2) || c.CredentialBlob.is_null() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let bytes = std::slice::from_raw_parts(c.CredentialBlob, n);
        let utf: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        Ok(Some(
            String::from_utf16(&utf).map_err(|_| io::ErrorKind::InvalidData)?,
        ))
    }
}
pub fn resolve() -> io::Result<(Key, String)> {
    for t in TARGETS {
        if let Some(key) = read(t)?
            && !key.trim().is_empty()
        {
            return Ok((Key::Stored, key.trim().into()));
        }
    }
    let env = std::env::var("DEEPSEEK_API_KEY").unwrap_or_default();
    Ok((
        if env.trim().is_empty() {
            Key::Missing
        } else {
            Key::Env
        },
        env.trim().into(),
    ))
}
pub fn change(key: &str, clear: bool) -> io::Result<Key> {
    if clear {
        for t in TARGETS.into_iter().rev() {
            if read(t)?.is_some()
                && unsafe { CredDeleteW(wide(t).as_ptr(), CRED_TYPE_GENERIC, 0) } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
    } else if !key.is_empty() {
        read(TARGETS[0])?;
        let mut user = wide(ACCOUNT);
        let mut target = wide(TARGETS[0]);
        let mut blob: Vec<u16> = key.encode_utf16().collect();
        let c = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            UserName: user.as_mut_ptr(),
            TargetName: target.as_mut_ptr(),
            CredentialBlob: blob.as_mut_ptr().cast(),
            CredentialBlobSize: (blob.len() * 2) as _,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        if unsafe { CredWriteW(&c, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // Verify using the exact priority and decoding used for the next recording.
    let (source, effective) = resolve()?;
    if (clear && source == Key::Stored)
        || (!clear && !key.is_empty() && (source != Key::Stored || effective != key))
    {
        return Err(io::Error::other("密钥回读不一致"));
    }
    Ok(source)
}

struct Clipboard;
impl Clipboard {
    fn open(h: HWND) -> Option<Self> {
        (unsafe { OpenClipboard(h) } != 0)
            .then_some(())
            .map(|_| Self)
    }
    fn put(&self, fmt: u32, bytes: &[u8]) -> bool {
        unsafe {
            if fmt == 0 {
                return false;
            }
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if mem.is_null() {
                return false;
            }
            let dst = GlobalLock(mem);
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
                GlobalUnlock(mem);
                // Ownership transfers to the system only on success.
                if !SetClipboardData(fmt, mem).is_null() {
                    return true;
                }
            }
            GlobalFree(mem);
            false
        }
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}
pub struct CopyRecord(u32, Vec<u8>);
impl CopyRecord {
    pub fn write(hwnd: HWND, text: &str) -> Option<Self> {
        if text.is_empty() || text.contains('\0') {
            return None;
        }
        let bytes: Vec<_> = wide(text).into_iter().flat_map(u16::to_le_bytes).collect();
        let clip = Clipboard::open(hwnd)?;
        unsafe {
            if EmptyClipboard() == 0 {
                return None;
            }
            for f in [
                "CanIncludeInClipboardHistory",
                "CanUploadToCloudClipboard",
                "ExcludeClipboardContentFromMonitorProcessing",
            ] {
                if !clip.put(RegisterClipboardFormatW(wide(f).as_ptr()), &[0; 4]) {
                    return None;
                }
            }
            if !clip.put(13, &bytes) {
                return None;
            }
            Some(Self(GetClipboardSequenceNumber(), bytes))
        }
    }
    pub fn clear(&self, hwnd: HWND) -> bool {
        let Some(_clip) = Clipboard::open(hwnd) else {
            return false;
        };
        unsafe {
            if self.0 == 0 || GetClipboardSequenceNumber() != self.0 || GetClipboardOwner() != hwnd
            {
                return true;
            }
            let m = GetClipboardData(13);
            if m.is_null() || GlobalSize(m) < self.1.len() {
                return false;
            }
            let data = GlobalLock(m);
            if data.is_null() {
                return false;
            }
            let equal = std::slice::from_raw_parts(data.cast::<u8>(), self.1.len()) == self.1;
            GlobalUnlock(m);
            !equal || EmptyClipboard() != 0
        }
    }
}
#[test]
fn local_settings_can_be_replaced() {
    let dir = PathBuf::from("target").join(format!(
        "dictapet-prefs-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let file = dir.join("Settings.json");
    for value in [21u32, 22, 29] {
        write_local_file(&file, value).unwrap();
        let bits = fs::read_to_string(&file).unwrap().parse::<u32>().unwrap();
        assert_eq!(Prefs::decode(bits).bits(), value);
    }
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}
#[test]
fn renamed_settings_only_fall_back_when_missing() {
    assert_eq!(fallback_if_missing(Ok(21), || panic!()).unwrap(), 21);
    assert_eq!(
        fallback_if_missing(Err(io::ErrorKind::NotFound.into()), || Ok(22)).unwrap(),
        22
    );
    let denied = io::ErrorKind::PermissionDenied;
    assert_eq!(
        fallback_if_missing::<u32>(Err(denied.into()), || panic!())
            .unwrap_err()
            .kind(),
        denied
    );
}
#[test]
fn chat_settings_and_prompt_are_independent_of_recognition() {
    let dir = PathBuf::from("target").join(format!("dictapet-chat-test-{}", std::process::id()));
    let file = dir.join("Chat.json");
    let prompt = dir.join("chat.txt");
    let default = ChatPrefs::default();
    assert_eq!(default.active_key(), None);
    assert_eq!(default.shortcut.unwrap().label(), "Ctrl+Alt+J");
    for shortcut in [None, Shortcut::new(6, 75), Shortcut::new(0, 113)] {
        let prefs = ChatPrefs {
            enabled: true,
            voice: Voice::Tide,
            style: "简练而温和".into(),
            shortcut,
            ..Default::default()
        };
        write_local_file(&file, serde_json::to_string(&prefs).unwrap()).unwrap();
        let saved = ChatPrefs::read(&file).unwrap();
        assert_eq!(saved, prefs);
        assert_eq!(saved.active_key(), shortcut);
    }
    write_local_file(&file, r#"{"shortcut":{"key":27,"modifiers":0}}"#).unwrap();
    assert!(ChatPrefs::read(&file).is_err());
    assert!(read_prompt(&prompt).is_none());
    create_prompt(&prompt).unwrap();
    assert_eq!(read_prompt(&prompt).unwrap(), DEFAULT_PROMPT.trim());
    write_local_file(&prompt, "\u{feff} 简短回答。\n").unwrap();
    create_prompt(&prompt).unwrap();
    assert_eq!(read_prompt(&prompt).as_deref(), Some("简短回答。"));
    for bad in ["  ", "a\0b", &"x".repeat(16_385)] {
        write_local_file(&prompt, bad).unwrap();
        assert!(read_prompt(&prompt).is_none());
    }
    fs::remove_file(prompt).unwrap();
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}
#[test]
fn preferences_round_trip() {
    for b in 0..32 {
        if b & 3 != 3 {
            let old = Prefs::decode(b);
            assert_eq!(old.bits(), b);
            assert!(!old.shows_translation(Kind::Speech));
            assert_eq!(old.language.name(), "英语");
            for language in Language::all() {
                for translation in [false, true] {
                    let prefs = Prefs {
                        language,
                        translation: [translation, true, true],
                        ..old
                    };
                    assert_eq!(Prefs::decode(prefs.bits()), prefs);
                }
            }
        }
    }
    assert_eq!(Prefs::decode(0xffff).auto, [false; 3]);
    assert_eq!(Prefs::default().auto, [false; 3]);
    assert!(!Prefs::default().autostart)
}

#[test]
fn shortcuts_and_each_recognition_mode_round_trip() {
    let old = Prefs::decode(61 | (3 << 6));
    assert_eq!(old.shortcut.unwrap().label(), "Ctrl+T");
    assert_eq!(old.translation, [true, true, true]);
    assert_eq!(old.auto, [true, false, false]);
    for mask in 0..128 {
        for shortcut in [
            None,
            Some(Shortcut::DEFAULT),
            Shortcut::new(5, 82),
            Shortcut::new(0, 112),
        ] {
            let mut prefs = Prefs {
                shortcut,
                file_shortcut: mask & 64 != 0,
                ..old
            };
            for (index, kind) in Kind::ALL.into_iter().enumerate() {
                if mask & (1 << index) != 0 {
                    prefs.toggle_auto(kind);
                }
                if mask & (8 << index) != 0 {
                    prefs.toggle_translation(kind);
                }
                assert_eq!(
                    prefs.auto_copy(kind),
                    old.auto_copy(kind) ^ (mask & (1 << index) != 0)
                );
                assert_eq!(
                    prefs.shows_translation(kind),
                    old.shows_translation(kind) ^ (mask & (8 << index) != 0)
                );
            }
            assert_eq!(Prefs::decode(prefs.bits()), prefs);
        }
    }
    assert!(Shortcut::new(0, 84).is_none());
    assert!(Shortcut::new(2, 27).is_none());
}
