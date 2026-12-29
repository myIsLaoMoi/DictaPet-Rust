use std::io;

use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "DictaPet";

fn command(exe: &std::path::Path) -> io::Result<String> {
    let path = exe
        .to_str()
        .ok_or_else(|| io::Error::other("程序路径编码无效"))?;
    let cmd = format!("\"{path}\" --autostart");
    if cmd.encode_utf16().count() > 260 {
        return Err(io::Error::other("程序路径过长"));
    }
    Ok(cmd)
}

fn matches_entry(value: &str, expected: &str) -> io::Result<bool> {
    if value.eq_ignore_ascii_case(expected) {
        Ok(true)
    } else {
        Err(io::Error::other("同名启动项指向其他程序或路径"))
    }
}

pub fn enabled() -> io::Result<bool> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_QUERY_VALUE);
    match key {
        Ok(key) => match key.get_value::<String, _>(VALUE_NAME) {
            Ok(value) => matches_entry(&value, &command(&std::env::current_exe()?)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    // Recheck before writing in case the entry changed while settings were open.
    if self::enabled()? == enabled {
        return Ok(());
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let cmd = command(&std::env::current_exe()?)?;
        let (key, _) = hkcu.create_subkey_with_flags(RUN_KEY, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        key.set_value(VALUE_NAME, &cmd)?;
    } else {
        let key = match hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        match key.delete_value(VALUE_NAME) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }?;
    }
    if self::enabled()? != enabled {
        return Err(io::Error::other("启动项回读不一致"));
    }
    Ok(())
}

#[test]
fn command_preserves_spaces_and_unicode() {
    let exe = std::path::Path::new(r"C:\我的 桌宠\DictaPet.exe");
    let cmd = command(exe).unwrap();
    assert_eq!(cmd, r#""C:\我的 桌宠\DictaPet.exe" --autostart"#);
    assert!(matches_entry(&cmd, &cmd).unwrap());
    assert!(matches_entry("another.exe", &cmd).is_err());
    assert!(command(std::path::Path::new(&"a".repeat(260))).is_err());
}
