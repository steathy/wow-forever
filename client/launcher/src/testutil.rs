//! Test support: temporary folders, spare ports, hex text, fake key tables and the test key, a process memory
//! without a process (`FakeMemory`), and a second process that holds fake key tables (`StandIn`). Compiled for
//! tests only.
use std::cell::{Cell, RefCell};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::keys::{Memory, Region};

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

/// Writes a fake key table at `at`, record by record, straight into `buf`: records 1 to 12, non-zero keys,
/// every record flagged except the ninth (like the game's own table).
pub fn fill_table(buf: &mut [u8], at: usize) {
    for i in 0..12 {
        let o = at + i * 40;
        buf[o..o + 4].copy_from_slice(&(i as u32 + 1).to_le_bytes());
        for k in 4..36 {
            buf[o + k] = ((i * 7 + k) % 250 + 1) as u8;
        }
        buf[o + 36] = if i == 8 { 0 } else { 1 };
        buf[o + 37] = 0;
        buf[o + 38] = 0;
        buf[o + 39] = 0;
    }
}

/// The key the tests write: A0 A1 ... BF.
pub fn test_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = 0xA0 + i as u8;
    }
    key
}

/// Memory for the scan and the watcher without a process: regions of bytes at fixed addresses.
pub struct FakeMemory {
    regions: Vec<(u64, RefCell<Vec<u8>>, bool)>, // base address, bytes, scannable
    writable: Cell<bool>,
}

impl FakeMemory {
    /// One scannable region of `size` zero bytes at address 0x10000.
    pub fn new(size: usize) -> FakeMemory {
        FakeMemory::with_regions(vec![(0x10000, size, true)])
    }

    /// Regions as (base address, size, scannable), in rising address order.
    pub fn with_regions(regions: Vec<(u64, usize, bool)>) -> FakeMemory {
        FakeMemory {
            regions: regions
                .into_iter()
                .map(|(base, size, scannable)| (base, RefCell::new(vec![0u8; size]), scannable))
                .collect(),
            writable: Cell::new(true),
        }
    }

    /// The first region's base address.
    pub fn base(&self) -> u64 {
        self.regions[0].0
    }

    /// A fake table at `offset` in the first region.
    pub fn put_table(&self, offset: usize) {
        fill_table(&mut self.regions[0].1.borrow_mut(), offset);
    }

    /// A fake table at an absolute address in whichever region holds it.
    pub fn put_table_at(&self, address: u64) {
        let (base, data, _) = self.holding(address).expect("an address inside a region");
        fill_table(&mut data.borrow_mut(), (address - base) as usize);
    }

    /// Zeroes `len` bytes at `offset` in the first region.
    pub fn clear(&self, offset: usize, len: usize) {
        self.regions[0].1.borrow_mut()[offset..offset + len].fill(0);
    }

    /// `len` bytes at `offset` in the first region.
    pub fn bytes(&self, offset: usize, len: usize) -> Vec<u8> {
        self.regions[0].1.borrow()[offset..offset + len].to_vec()
    }

    /// Whether `write` succeeds (a game that runs as administrator refuses it).
    pub fn set_writable(&self, on: bool) {
        self.writable.set(on);
    }

    fn holding(&self, address: u64) -> Option<(u64, &RefCell<Vec<u8>>, bool)> {
        self.regions
            .iter()
            .find(|(base, data, _)| address >= *base && address < *base + data.borrow().len() as u64)
            .map(|(base, data, scannable)| (*base, data, *scannable))
    }
}

impl Memory for FakeMemory {
    fn region(&self, address: u64) -> Option<Region> {
        self.regions
            .iter()
            .find(|(base, data, _)| address < *base + data.borrow().len() as u64)
            .map(|(base, data, scannable)| Region {
                base: *base,
                size: data.borrow().len() as u64,
                scannable: *scannable,
            })
    }

    fn read(&self, address: u64, buf: &mut [u8]) -> Option<usize> {
        let (base, data, _) = self.holding(address)?;
        let data = data.borrow();
        let start = (address - base) as usize;
        let n = buf.len().min(data.len() - start);
        buf[..n].copy_from_slice(&data[start..start + n]);
        Some(n)
    }

    /// Refuses as Windows does: access denied (5) when not writable, a partial copy (299) outside the regions.
    fn write(&self, address: u64, bytes: &[u8]) -> std::io::Result<()> {
        if !self.writable.get() {
            return Err(std::io::Error::from_raw_os_error(5));
        }
        let Some((base, data, _)) = self.holding(address) else {
            return Err(std::io::Error::from_raw_os_error(299));
        };
        let mut data = data.borrow_mut();
        let start = (address - base) as usize;
        if start + bytes.len() > data.len() {
            return Err(std::io::Error::from_raw_os_error(299));
        }
        data[start..start + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}

/// Where the stand-in puts the table in each of its 4096-byte buffers.
pub const STANDIN_OFFSET: usize = 1000;

/// A second process that holds fake key tables: this test program, started again so that it runs only
/// `standin_child` below. It keeps writing the key of record 8 of each table to a file, one line of hex per
/// table, so a test can see what the process itself reads from its memory.
pub struct StandIn {
    child: Child,
    out: PathBuf,
}

impl StandIn {
    /// Starts the stand-in with `tables` fake tables and waits until it reports them.
    pub fn start(tables: usize) -> StandIn {
        let out = std::env::temp_dir().join(format!("wfl-standin-{}-{}.txt", std::process::id(), unique()));
        let _ = std::fs::remove_file(&out);
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "testutil::standin_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("WFL_STANDIN_TABLES", tables.to_string())
            .env("WFL_STANDIN_OUT", &out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let standin = StandIn { child, out };
        assert!(
            standin.wait_for(|keys| keys.len() == tables),
            "the stand-in did not report its tables"
        );
        standin
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The key of record 8 of each table, as the stand-in reads it now (upper-case hex).
    pub fn keys(&self) -> Vec<String> {
        std::fs::read_to_string(&self.out)
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// Waits up to 10 s until `done(keys)` holds.
    pub fn wait_for(&self, done: impl Fn(&[String]) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if done(&self.keys()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// The process's exit code once it has ended; `None` while it runs.
    pub fn exit_code(&mut self) -> Option<i32> {
        self.child.try_wait().ok().flatten().and_then(|status| status.code())
    }

    /// Ends the process (the "game" was closed).
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.kill();
        let _ = std::fs::remove_file(&self.out);
    }
}

/// The stand-in process itself. A normal `cargo test` skips it (ignored); `cargo test -- --ignored` runs it
/// without the environment variables, and it returns at once.
#[test]
#[ignore = "runs only as the stand-in process, started by StandIn::start"]
fn standin_child() {
    let (Ok(tables), Ok(out)) = (std::env::var("WFL_STANDIN_TABLES"), std::env::var("WFL_STANDIN_OUT")) else {
        return;
    };
    let tables: usize = tables.parse().unwrap();
    let mut buffers: Vec<Vec<u8>> = Vec::new();
    for _ in 0..tables {
        let mut buffer = vec![0u8; 4096];
        fill_table(&mut buffer, STANDIN_OFFSET);
        buffers.push(buffer); // moves the pointer, not the bytes
    }
    let end = Instant::now() + Duration::from_secs(120); // never outlive a test run by much
    while Instant::now() < end {
        let mut text = String::new();
        for buffer in &buffers {
            let key = STANDIN_OFFSET + 7 * 40 + 4;
            for k in 0..32 {
                // volatile: another process changes these bytes
                let byte = unsafe { std::ptr::read_volatile(buffer.as_ptr().add(key + k)) };
                text.push_str(&format!("{byte:02X}"));
            }
            text.push('\n');
        }
        let temp = format!("{out}.tmp");
        if std::fs::write(&temp, &text).is_ok() {
            let _ = std::fs::rename(&temp, &out);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
