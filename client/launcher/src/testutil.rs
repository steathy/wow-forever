//! Test support: temporary folders, spare ports, hex text. Later tasks add the fake memory and the stand-in
//! process. Compiled for tests only.
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A number that is different on every call in this process.
pub fn unique() -> u32 {
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// A folder under the system temp folder; removed with everything in it when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        let dir = std::env::temp_dir().join(format!("wfl-test-{}-{}", std::process::id(), unique()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A port on 127.0.0.1 that was free a moment ago.
pub fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Two different ports on 127.0.0.1 that were free a moment ago.
pub fn two_free_ports() -> (u16, u16) {
    let a = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let b = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    (a.local_addr().unwrap().port(), b.local_addr().unwrap().port())
}

/// Upper-case hex without separators.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

#[test]
fn temp_dirs_are_separate_and_removed() {
    let (a, b) = (TempDir::new(), TempDir::new());
    assert_ne!(a.path(), b.path());
    let kept = a.path().to_path_buf();
    std::fs::write(kept.join("file.txt"), "x").unwrap();
    drop(a);
    assert!(!kept.exists());
}

#[test]
fn spare_ports_differ_and_hex_is_upper_case() {
    let (a, b) = two_free_ports();
    assert_ne!(a, b);
    assert_ne!(free_port(), 0);
    assert_eq!(hex(&[0x00, 0xAB, 0x7F]), "00AB7F");
}
