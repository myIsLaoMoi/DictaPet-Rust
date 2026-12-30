//! Real executable and anonymous pipes, intentionally no device, network or credentials.
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn launch() -> Child {
    launch_mode(b'R')
}
fn launch_mode(mode: u8) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_DictaPet"))
        .creation_flags(0x08000000)
        .arg("--simulate-capture")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(&[mode]).unwrap();
    let mut ack = [0];
    child.stdout.as_mut().unwrap().read_exact(&mut ack).unwrap();
    assert_eq!(&ack, b"R");
    child
}
#[test]
fn chat_waits_for_explicit_stop_or_cancellation() {
    let mut child = launch_mode(b'J');
    // Longer than the simulated transcription's automatic two-second stop.
    std::thread::sleep(Duration::from_millis(2300));
    assert!(child.try_wait().unwrap().is_none());
    child.stdin.take().unwrap().write_all(b"S").unwrap();
    let data = child.wait_with_output().unwrap();
    assert!(data.status.success());
    assert_eq!(&data.stdout[..5], b"FRIFF");
    let mut child = launch_mode(b'J');
    drop(child.stdin.take());
    let data = child.wait_with_output().unwrap();
    assert_eq!(data.stdout, b"E");
}
#[test]
fn stop_delivers_wav() {
    let mut child = launch();
    child.stdin.take().unwrap().write_all(b"S").unwrap();
    let data = child.wait_with_output().unwrap();
    assert!(data.status.success());
    assert_eq!(&data.stdout[..5], b"FRIFF");
    assert_eq!(data.stdout.len(), 1 + 44 + 32000);
}
#[test]
fn cancel_or_parent_exit_never_delivers_audio() {
    for i in 0..32 {
        let mut child = launch();
        if i % 2 == 0 {
            child.stdin.as_mut().unwrap().write_all(b"C").unwrap()
        }
        drop(child.stdin.take());
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(3) {
                let _ = child.kill();
                panic!("child did not stop")
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let data = child.wait_with_output().unwrap();
        assert_eq!(&data.stdout, b"E");
    }
}
