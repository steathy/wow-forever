//! The game's key table: find it in the game's memory, write the server key into it, read it back.
//!
//! A table is 12 records of 40 bytes: the number 1-12 (u32), a 32-byte key that is not all zero, a flag 0 or 1,
//! a byte 0 or 0x7F and two zero bytes; at least 6 records are flagged. The game builds it when Log in is
//! pressed. The key is written only when exactly one table exists (see `session`): writing into the second
//! table the game builds while the world loads crashed it.

use std::ffi::c_void;
use std::io;

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Memory::{
    VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};

use crate::winutil::from_wide;

pub const RECORDS: usize = 12;
pub const RECORD_SIZE: usize = 40;
pub const TABLE_SIZE: usize = RECORDS * RECORD_SIZE;
/// The scan reads this much at a time, into one buffer that every scan reuses.
pub const CHUNK: usize = 8 << 20;

/// True when a key table starts at the beginning of `bytes`: record i holds the number i+1, a 32-byte key that is
/// not all zero, a flag 0 or 1, a byte 0 or 0x7F and two zero bytes; at least 6 records are flagged.
pub fn is_table(bytes: &[u8]) -> bool {
    if bytes.len() < TABLE_SIZE {
        return false;
    }
    let mut flagged = 0;
    for i in 0..RECORDS {
        let record = &bytes[i * RECORD_SIZE..(i + 1) * RECORD_SIZE];
        if u32::from_le_bytes([record[0], record[1], record[2], record[3]]) != i as u32 + 1 {
            return false;
        }
        let (flag, extra) = (record[36], record[37]);
        if flag > 1 || (extra != 0 && extra != 0x7F) || record[38] != 0 || record[39] != 0 {
            return false;
        }
        if record[4..36].iter().all(|&b| b == 0) {
            return false;
        }
        flagged += flag as u32;
    }
    flagged >= 6
}

/// Adds the address of every table in `buf` (which starts at address `base`) to `found`. Only offsets that are
/// multiples of 4 are tested.
pub fn scan_chunk(buf: &[u8], base: u64, found: &mut Vec<u64>) {
    let mut i = 0;
    while i + TABLE_SIZE <= buf.len() {
        if buf[i] == 1 && buf[i + 1] == 0 && buf[i + RECORD_SIZE] == 2 && is_table(&buf[i..]) {
            found.push(base + i as u64);
        }
        i += 4;
    }
}

/// One stretch of a process's address space, as `VirtualQueryEx` describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub size: u64,
    /// Committed, private and exactly PAGE_READWRITE: where the game keeps the table.
    pub scannable: bool,
}

/// A process's memory. The real one is `ProcessMemory`; the tests have a fake.
pub trait Memory {
    /// The region that holds `address`, or the next one above it; `None` past the last region.
    fn region(&self, address: u64) -> Option<Region>;
    /// Reads into `buf`; the number of bytes read, or `None` when the read failed.
    fn read(&self, address: u64, buf: &mut [u8]) -> Option<usize>;
    /// Writes all of `data`; the error says why not (from Windows, for a real process).
    fn write(&self, address: u64, data: &[u8]) -> io::Result<()>;
}

/// Searches a process's memory for key tables, with one buffer for every scan.
pub struct Scanner {
    buf: Vec<u8>,
}

impl Default for Scanner {
    fn default() -> Scanner {
        Scanner::new()
    }
}

impl Scanner {
    pub fn new() -> Scanner {
        Scanner::with_chunk(CHUNK)
    }

    /// A smaller chunk, for tests. It must be a multiple of 4 and larger than a table.
    pub fn with_chunk(chunk: usize) -> Scanner {
        assert!(chunk % 4 == 0 && chunk > TABLE_SIZE);
        Scanner { buf: vec![0u8; chunk] }
    }

    /// The addresses of every key table in the scannable regions.
    pub fn find(&mut self, memory: &dyn Memory) -> Vec<u64> {
        let mut found = Vec::new();
        let chunk = self.buf.len() as u64;
        let mut address = 0u64;
        while let Some(region) = memory.region(address) {
            if region.size == 0 {
                break;
            }
            if region.scannable {
                let mut pos = 0u64;
                while pos < region.size {
                    let want = chunk.min(region.size - pos) as usize;
                    let Some(got) = memory.read(region.base + pos, &mut self.buf[..want]) else {
                        break;
                    };
                    scan_chunk(&self.buf[..got.min(want)], region.base + pos, &mut found);
                    if pos + want as u64 >= region.size {
                        break;
                    }
                    // step back 476 bytes: a table across the chunk border is still seen, and only once
                    pos += (want - TABLE_SIZE + 4) as u64;
                }
            }
            let Some(next) = region.base.checked_add(region.size) else {
                break;
            };
            address = next;
        }
        found
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableState {
    /// No table there (any more), or it cannot be read.
    Invalid,
    /// A table whose record of the region group holds another key (the game's own).
    Original,
    /// A table whose record of the region group holds the server key.
    Patched,
}

/// A region group names one of the table's records: 1-12.
fn is_group(group: u32) -> bool {
    (1..=RECORDS as u32).contains(&group)
}

/// What is at `table` now. `group` is 1-12; any other names no record, so the state is `Invalid`.
pub fn state(memory: &dyn Memory, table: u64, group: u32, key: &[u8; 32]) -> TableState {
    let mut bytes = [0u8; TABLE_SIZE];
    if !is_group(group) || memory.read(table, &mut bytes) != Some(TABLE_SIZE) || !is_table(&bytes) {
        return TableState::Invalid;
    }
    let at = (group as usize - 1) * RECORD_SIZE + 4;
    if bytes[at..at + 32] == key[..] {
        TableState::Patched
    } else {
        TableState::Original
    }
}

/// Writes the key into the record of the region group and reads the table back. `group` is 1-12; for any other
/// nothing is written: this writes into another process's memory, so it never writes outside the table. The error
/// says why the key is not in the table.
pub fn write(memory: &dyn Memory, table: u64, group: u32, key: &[u8; 32]) -> io::Result<()> {
    if !is_group(group) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("region group {group} is outside 1-12"),
        ));
    }
    let at = table + (group as u64 - 1) * RECORD_SIZE as u64 + 4;
    memory.write(at, key)?;
    if state(memory, table, group, key) != TableState::Patched {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "the key did not read back from the table",
        ));
    }
    Ok(())
}

/// Another process, opened with the rights the watcher needs: query information, VM read, write and operation,
/// and synchronize (to see it exit).
pub struct ProcessMemory {
    handle: HANDLE,
}

// The handle is only a number that the process owns; it may be used from the watcher thread.
unsafe impl Send for ProcessMemory {}

impl ProcessMemory {
    /// Windows' error when the process cannot be opened (for example: it ended, or it runs as administrator and the
    /// launcher does not).
    pub fn open(pid: u32) -> io::Result<ProcessMemory> {
        let access =
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_VM_OPERATION | PROCESS_SYNCHRONIZE;
        unsafe { OpenProcess(access, false, pid) }
            .map(|handle| ProcessMemory { handle })
            .map_err(|e| crate::winutil::io_error(&e))
    }

    /// Waits up to `ms` milliseconds for the process to end; true when it has ended.
    pub fn wait_exit(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.handle, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for ProcessMemory {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

impl Memory for ProcessMemory {
    fn region(&self, address: u64) -> Option<Region> {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
        let got = unsafe { VirtualQueryEx(self.handle, Some(address as usize as *const c_void), &mut info, size) };
        if got == 0 {
            return None;
        }
        Some(Region {
            base: info.BaseAddress as usize as u64,
            size: info.RegionSize as u64,
            scannable: info.State == MEM_COMMIT && info.Type == MEM_PRIVATE && info.Protect == PAGE_READWRITE,
        })
    }

    fn read(&self, address: u64, buf: &mut [u8]) -> Option<usize> {
        let mut got = 0usize;
        let at = address as usize as *const c_void;
        unsafe {
            ReadProcessMemory(
                self.handle,
                at,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                Some(&mut got),
            )
        }
        .ok()?;
        Some(got)
    }

    fn write(&self, address: u64, data: &[u8]) -> io::Result<()> {
        let mut done = 0usize;
        let at = address as usize as *const c_void;
        unsafe {
            WriteProcessMemory(
                self.handle,
                at,
                data.as_ptr() as *const c_void,
                data.len(),
                Some(&mut done),
            )
        }
        .map_err(|e| crate::winutil::io_error(&e))?;
        if done != data.len() {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("only {done} of {} bytes were written", data.len()),
            ));
        }
        Ok(())
    }
}

/// A running program: its process id and, when it can be read, the path of its exe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameProcess {
    pub pid: u32,
    pub path: String,
}

/// Every running Wow.exe.
pub fn find_games() -> Vec<GameProcess> {
    processes_named("Wow.exe")
}

/// Every running process whose exe has this name (case does not matter).
pub fn processes_named(exe: &str) -> Vec<GameProcess> {
    process_names()
        .into_iter()
        .filter(|(_, name)| name.eq_ignore_ascii_case(exe))
        .map(|(pid, _)| GameProcess {
            pid,
            path: image_path(pid),
        })
        .collect()
}

/// Every running process: its id and its exe's file name, from one snapshot.
pub fn process_names() -> Vec<(u32, String)> {
    let mut found = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            found.push((entry.th32ProcessID, from_wide(&entry.szExeFile)));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// The full path of a process's exe, or empty when it cannot be read.
fn image_path(pid: u32) -> String {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(process);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{fill_table, hex, test_key, FakeMemory, StandIn};

    fn table() -> Vec<u8> {
        let mut bytes = vec![0u8; TABLE_SIZE];
        fill_table(&mut bytes, 0);
        bytes
    }

    #[test]
    fn a_valid_table_is_recognised() {
        assert_eq!(TABLE_SIZE, 480);
        assert!(is_table(&table()));
    }

    #[test]
    fn each_broken_rule_is_refused() {
        let with = |change: fn(&mut Vec<u8>)| {
            let mut bytes = table();
            change(&mut bytes);
            is_table(&bytes)
        };
        assert!(!with(|b| b[3 * 40] = 9)); // record 4 does not hold the number 4
        assert!(!with(|b| b[36] = 2)); // a flag that is not 0 or 1
        assert!(!with(|b| b[37] = 1)); // the byte after the flag is not 0 or 0x7F
        assert!(!with(|b| b[38] = 1)); // padding that is not zero
        assert!(!with(|b| b[39] = 1));
        assert!(!with(|b| b[5 * 40 + 4..5 * 40 + 36].fill(0))); // a key that is all zero
        assert!(!with(|b| b.truncate(TABLE_SIZE - 1))); // too short
        assert!(with(|b| b[37] = 0x7F)); // 0x7F is allowed there
    }

    #[test]
    fn at_least_six_records_must_be_flagged() {
        let mut bytes = table(); // 11 flagged
        for i in 0..5 {
            bytes[i * 40 + 36] = 0;
        }
        assert!(is_table(&bytes)); // 6 left
        bytes[5 * 40 + 36] = 0;
        assert!(!is_table(&bytes)); // 5 left
    }

    #[test]
    fn a_chunk_is_searched_at_offsets_that_are_multiples_of_four() {
        let mut buf = vec![0u8; 4096];
        fill_table(&mut buf, 1000);
        let mut found = Vec::new();
        scan_chunk(&buf, 0x5000, &mut found);
        assert_eq!(found, vec![0x5000 + 1000]);

        let mut buf = vec![0u8; 4096];
        fill_table(&mut buf, 1002);
        found.clear();
        scan_chunk(&buf, 0, &mut found);
        assert!(found.is_empty());
    }

    #[test]
    fn a_table_is_seen_exactly_once_wherever_it_lies_also_across_a_chunk_border() {
        let mut scanner = Scanner::with_chunk(1024);
        for offset in (0..=4096 - TABLE_SIZE).step_by(4) {
            let memory = FakeMemory::new(4096);
            memory.put_table(offset);
            assert_eq!(
                scanner.find(&memory),
                vec![memory.base() + offset as u64],
                "offset {offset}"
            );
        }
    }

    #[test]
    fn every_scannable_region_is_searched_and_the_others_are_skipped() {
        let memory = FakeMemory::with_regions(vec![
            (0x10000, 4096, true),
            (0x20000, 4096, false),
            (0x30000, 8192, true),
        ]);
        memory.put_table_at(0x10000 + 1000);
        memory.put_table_at(0x20000 + 1000); // not scannable: must not be found
        memory.put_table_at(0x30000 + 5000);
        assert_eq!(
            Scanner::with_chunk(2048).find(&memory),
            vec![0x10000 + 1000, 0x30000 + 5000]
        );
    }

    #[test]
    fn state_and_write_work_on_the_record_of_the_region_group() {
        let memory = FakeMemory::new(4096);
        memory.put_table(1000);
        let (table, key) = (memory.base() + 1000, test_key());
        let before = memory.bytes(1000, TABLE_SIZE);
        assert_eq!(state(&memory, table, 8, &key), TableState::Original);
        assert!(write(&memory, table, 8, &key).is_ok());
        assert_eq!(state(&memory, table, 8, &key), TableState::Patched);

        // only the 32 key bytes of record 8 changed
        let after = memory.bytes(1000, TABLE_SIZE);
        let at = 7 * 40 + 4;
        assert_eq!(after[at..at + 32], key);
        assert_eq!(after[..at], before[..at]);
        assert_eq!(after[at + 32..], before[at + 32..]);

        assert_eq!(state(&memory, table + 4, 8, &key), TableState::Invalid); // no table starts there
        assert_eq!(state(&memory, 0x9999_0000, 8, &key), TableState::Invalid); // unreadable
    }

    #[test]
    fn a_region_group_outside_1_to_12_is_never_written() {
        let memory = FakeMemory::new(4096);
        memory.put_table(1000);
        let (table, key) = (memory.base() + 1000, test_key());
        let before = memory.bytes(0, 4096);
        for group in [0, 13, u32::MAX] {
            assert_eq!(state(&memory, table, group, &key), TableState::Invalid, "group {group}");
            assert!(write(&memory, table, group, &key).is_err(), "group {group}");
            assert_eq!(memory.bytes(0, 4096), before, "group {group}"); // not one byte changed
        }
    }

    #[test]
    fn a_write_that_the_process_refuses_is_reported() {
        let memory = FakeMemory::new(4096);
        memory.put_table(1000);
        memory.set_writable(false);
        let refused = write(&memory, memory.base() + 1000, 8, &test_key()).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(5)); // the fake refuses as Windows does: access denied
        assert_eq!(
            state(&memory, memory.base() + 1000, 8, &test_key()),
            TableState::Original
        );
    }

    #[test]
    fn another_process_one_table_is_found_written_and_read_back_by_that_process() {
        let mut standin = StandIn::start(1);
        let memory = ProcessMemory::open(standin.pid()).expect("open the stand-in");
        let found = Scanner::new().find(&memory);
        assert_eq!(found.len(), 1, "{found:x?}");
        let key = test_key();
        assert_eq!(state(&memory, found[0], 8, &key), TableState::Original);
        assert!(write(&memory, found[0], 8, &key).is_ok());
        assert_eq!(state(&memory, found[0], 8, &key), TableState::Patched);
        assert!(
            standin.wait_for(|keys| keys.len() == 1 && keys[0] == hex(&key)),
            "{:?}",
            standin.keys()
        );

        assert!(!memory.wait_exit(0));
        standin.kill();
        assert!(memory.wait_exit(5000));
    }

    #[test]
    fn another_process_two_tables_are_both_reported() {
        let standin = StandIn::start(2);
        let memory = ProcessMemory::open(standin.pid()).expect("open the stand-in");
        assert_eq!(Scanner::new().find(&memory).len(), 2);
    }

    #[test]
    fn running_programs_are_listed_by_exe_name() {
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().to_string();
        let me = processes_named(&name.to_ascii_uppercase())
            .into_iter()
            .find(|p| p.pid == std::process::id());
        let me = me.expect("this test program is running");
        assert!(
            me.path.to_ascii_lowercase().ends_with(&name.to_ascii_lowercase()),
            "{}",
            me.path
        );
        assert!(processes_named("no-such-program-wfl.exe").is_empty());
    }
}
