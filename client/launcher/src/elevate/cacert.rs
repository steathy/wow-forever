//! The Trust CA task: the checks of client/trust-ca.ps1, then the import into LocalMachine\Root of exactly the
//! bytes that were checked.

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::{s, PCSTR};
use windows::Win32::Foundation::RtlNtStatusToDosError;
use windows::Win32::Security::Cryptography::{
    BCryptHash, CertAddEncodedCertificateToStore, CertCloseStore, CertCreateCertificateContext, CertFindExtension,
    CertFreeCertificateContext, CertOpenStore, CryptDecodeObject, BCRYPT_SHA256_ALG_HANDLE,
    CERT_BASIC_CONSTRAINTS2_INFO, CERT_CONTEXT, CERT_EXTENSION, CERT_OPEN_STORE_FLAGS, CERT_QUERY_ENCODING_TYPE,
    HCRYPTPROV_LEGACY, X509_ASN_ENCODING,
};

use super::{
    because, split_code, unexpected, Outcome, EXIT_CA_DUPLICATE, EXIT_CA_FINGERPRINT, EXIT_CA_HASH, EXIT_CA_IMPORT,
    EXIT_CA_NOT_A_CERTIFICATE, EXIT_CA_NOT_CA, EXIT_CA_NOT_CRITICAL, EXIT_CA_NO_CONSTRAINTS, EXIT_CA_READ,
    EXIT_CA_WRONG_CONSTRAINTS, EXIT_OK,
};
use crate::winutil::{io_error, wide};

/// DER of NameConstraints { permittedSubtrees [ GeneralSubtree { dNSName "actual.battle.net" } ] }, as
/// scripts/gen-certs.sh writes it. The CA's extension must be exactly this.
pub const NAME_CONSTRAINTS: &str = "3017A0153013821161637475616C2E626174746C652E6E6574";

const OID_BASIC_CONSTRAINTS: PCSTR = s!("2.5.29.19");
const OID_NAME_CONSTRAINTS: PCSTR = s!("2.5.29.30");
/// CryptDecodeObject's structure type X509_BASIC_CONSTRAINTS2.
const BASIC_CONSTRAINTS2: PCSTR = PCSTR(15 as *const u8);
/// CertOpenStore's providers CERT_STORE_PROV_MEMORY and CERT_STORE_PROV_SYSTEM_W.
const STORE_PROVIDER_MEMORY: PCSTR = PCSTR(2 as *const u8);
const STORE_PROVIDER_SYSTEM: PCSTR = PCSTR(10 as *const u8);
/// CERT_SYSTEM_STORE_LOCAL_MACHINE
const SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
/// CERT_STORE_ADD_REPLACE_EXISTING
const ADD_REPLACE_EXISTING: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaError {
    /// The file could not be read: Windows' error number and text.
    Read {
        code: Option<i32>,
        text: String,
    },
    /// The file is not a certificate.
    NotACertificate,
    /// Windows could not compute the SHA-256: its error number (converted from the NTSTATUS) and text.
    Hash {
        code: i32,
        text: String,
    },
    /// Two extensions of this kind ("basicConstraints" or "name-constraints"): programs may read different ones.
    Duplicate(&'static str),
    /// The SHA-256 of the certificate is not the expected one (both as upper-case hex).
    Fingerprint {
        actual: String,
        expected: String,
    },
    /// Its basic constraints do not say CA.
    NotCa,
    NoNameConstraints,
    NotCritical,
    /// The name-constraints extension is not exactly `NAME_CONSTRAINTS`; this is what it holds.
    WrongConstraints(String),
    /// Windows refused the import: its error number (when it is a Windows error) and text.
    Import {
        code: Option<i32>,
        text: String,
    },
}

impl CaError {
    fn read(e: &io::Error) -> CaError {
        CaError::Read {
            code: e.raw_os_error(),
            text: e.to_string(),
        }
    }

    fn import(e: &windows::core::Error) -> CaError {
        let e = io_error(e);
        CaError::Import {
            code: e.raw_os_error(),
            text: e.to_string(),
        }
    }
}

/// Upper-case hex without separators.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// A fingerprint as typed or pasted: colons and whitespace removed, upper case.
pub fn normalize_fingerprint(text: &str) -> String {
    text.chars()
        .filter(|c| *c != ':' && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Standard base64 (whitespace and padding skipped); `None` for any other character.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0u32);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        bits = (bits << 6) | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

/// The certificate's DER: the base64 between the PEM lines when the file has them, otherwise the file itself.
pub fn der_of(file: &[u8]) -> Option<Vec<u8>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let text = String::from_utf8_lossy(file);
    match text.find(BEGIN) {
        Some(begin) => {
            let body = &text[begin + BEGIN.len()..];
            base64_decode(&body[..body.find(END)?])
        }
        None => Some(file.to_vec()),
    }
}

/// SHA-256 by Windows (CNG). The error is Windows' error number: `BCryptHash` returns an NTSTATUS, which is converted
/// with `RtlNtStatusToDosError` (for example `0xC000000D` → 87).
pub fn sha256(data: &[u8]) -> Result<[u8; 32], i32> {
    let mut hash = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) };
    if status.is_ok() {
        Ok(hash)
    } else {
        Err(unsafe { RtlNtStatusToDosError(status) } as i32)
    }
}

/// How many of the extensions have this object identifier.
unsafe fn count_of(extensions: &[CERT_EXTENSION], oid: &str) -> usize {
    extensions
        .iter()
        .filter(|e| !e.pszObjId.is_null() && e.pszObjId.as_bytes() == oid.as_bytes())
        .count()
}

/// The checks of trust-ca.ps1, in its order, on the certificate's DER.
pub fn check(der: &[u8], expected_sha256: &str) -> Result<(), CaError> {
    unsafe {
        let context = CertCreateCertificateContext(X509_ASN_ENCODING, der);
        if context.is_null() {
            return Err(CaError::NotACertificate);
        }
        let result = check_context(context, der, expected_sha256);
        let _ = CertFreeCertificateContext(Some(context as *const CERT_CONTEXT));
        result
    }
}

unsafe fn check_context(context: *const CERT_CONTEXT, der: &[u8], expected_sha256: &str) -> Result<(), CaError> {
    let actual = hex(&sha256(der).map_err(|code| CaError::Hash {
        code,
        text: io::Error::from_raw_os_error(code).to_string(),
    })?);
    let expected = normalize_fingerprint(expected_sha256);
    if actual != expected {
        return Err(CaError::Fingerprint { actual, expected });
    }
    let info = &*(*context).pCertInfo;
    let extensions: &[CERT_EXTENSION] = if info.cExtension == 0 || info.rgExtension.is_null() {
        &[]
    } else {
        std::slice::from_raw_parts(info.rgExtension, info.cExtension as usize)
    };
    // CertFindExtension returns the first of two: refuse two, so that every program reads the same extension
    if count_of(extensions, "2.5.29.19") > 1 {
        return Err(CaError::Duplicate("basicConstraints"));
    }
    if count_of(extensions, "2.5.29.30") > 1 {
        return Err(CaError::Duplicate("name-constraints"));
    }
    let basic = CertFindExtension(OID_BASIC_CONSTRAINTS, extensions);
    if basic.is_null() || !says_ca(&*basic) {
        return Err(CaError::NotCa);
    }
    let constraints = CertFindExtension(OID_NAME_CONSTRAINTS, extensions);
    if constraints.is_null() {
        return Err(CaError::NoNameConstraints);
    }
    let constraints = &*constraints;
    if !constraints.fCritical.as_bool() {
        return Err(CaError::NotCritical);
    }
    let found = hex(value_of(constraints));
    if found != NAME_CONSTRAINTS {
        return Err(CaError::WrongConstraints(found));
    }
    Ok(())
}

/// An extension's value: the DER inside its OCTET STRING.
unsafe fn value_of(extension: &CERT_EXTENSION) -> &[u8] {
    if extension.Value.pbData.is_null() {
        &[]
    } else {
        std::slice::from_raw_parts(extension.Value.pbData, extension.Value.cbData as usize)
    }
}

/// Decodes a basic-constraints extension; true when it says CA.
unsafe fn says_ca(extension: &CERT_EXTENSION) -> bool {
    let mut decoded = CERT_BASIC_CONSTRAINTS2_INFO::default();
    let mut size = std::mem::size_of::<CERT_BASIC_CONSTRAINTS2_INFO>() as u32;
    let target = &mut decoded as *mut CERT_BASIC_CONSTRAINTS2_INFO as *mut c_void;
    CryptDecodeObject(
        X509_ASN_ENCODING,
        BASIC_CONSTRAINTS2,
        value_of(extension),
        0,
        Some(target),
        &mut size,
    )
    .is_ok()
        && decoded.fCA.as_bool()
}

/// Reads the file once and checks those bytes. Ok: the checked DER, the only bytes that may be imported.
pub fn check_file(file: &Path, expected_sha256: &str) -> Result<Vec<u8>, CaError> {
    let bytes = fs::read(file).map_err(|e| CaError::read(&e))?;
    let der = der_of(&bytes).ok_or(CaError::NotACertificate)?;
    check(&der, expected_sha256)?;
    Ok(der)
}

/// The checked certificate, copied for the elevated helper into a file of its own: the helper does not see the
/// user's mapped network drives (nor the window's working folder), so it gets this local, absolute path instead of
/// the picked one. The helper checks that file again, so a copy swapped in between is only ever refused. The file
/// is removed when this is dropped.
pub struct HelperCopy {
    path: PathBuf,
}

/// Numbers the copies of this run; with the process id, each copy gets a name of its own.
static COPIES: AtomicU32 = AtomicU32::new(0);

impl HelperCopy {
    /// Writes `der` to a new file in `folder` (the user's %TEMP%). A file that is there already is never reused.
    pub fn write_in(folder: &Path, der: &[u8]) -> io::Result<HelperCopy> {
        loop {
            let n = COPIES.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!("wow-forever-ca-{}-{n}.crt", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let copy = HelperCopy { path }; // removes the file again if the write fails
                    file.write_all(der)?;
                    return Ok(copy);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for HelperCopy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Where `import` adds the certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// The PC's Trusted Root Certification Authorities (needs administrator rights).
    LocalMachineRoot,
    /// A store that exists only in memory, for tests.
    Memory,
}

/// Adds exactly these bytes to the store (an identical certificate that is already there is replaced).
pub fn import(der: &[u8], store: Store) -> Result<(), CaError> {
    let none = CERT_QUERY_ENCODING_TYPE(0);
    unsafe {
        let opened = match store {
            Store::LocalMachineRoot => {
                let name = wide("Root");
                let flags = CERT_OPEN_STORE_FLAGS(SYSTEM_STORE_LOCAL_MACHINE);
                CertOpenStore(
                    STORE_PROVIDER_SYSTEM,
                    none,
                    HCRYPTPROV_LEGACY(0),
                    flags,
                    Some(name.as_ptr() as *const c_void),
                )
            }
            Store::Memory => CertOpenStore(
                STORE_PROVIDER_MEMORY,
                none,
                HCRYPTPROV_LEGACY(0),
                CERT_OPEN_STORE_FLAGS(0),
                None,
            ),
        };
        let handle = opened.map_err(|e| CaError::import(&e))?;
        let added = CertAddEncodedCertificateToStore(handle, X509_ASN_ENCODING, der, ADD_REPLACE_EXISTING, None);
        let _ = CertCloseStore(handle, 0);
        added.map_err(|e| CaError::import(&e))
    }
}

/// The elevated task `--trust-ca <file> <sha256>`: reads the file once, checks those bytes, imports those
/// bytes. The file cannot be swapped between the check and the import.
pub fn run(file: &Path, sha256: &str) -> i32 {
    run_into(file, sha256, Store::LocalMachineRoot)
}

/// `run` with the store as a parameter. The tests use `Store::Memory`, so that a check that wrongly passed would
/// still put no test CA into LocalMachine\Root.
fn run_into(file: &Path, sha256: &str, store: Store) -> i32 {
    match check_file(file, sha256).and_then(|der| import(&der, store)) {
        Ok(()) => EXIT_OK,
        Err(error) => exit_code(&error),
    }
}

/// The helper's exit code for an error, with Windows' error packed in where there is one (`elevate::exit_code`).
pub fn exit_code(error: &CaError) -> i32 {
    match error {
        CaError::Read { code, .. } => super::exit_code(EXIT_CA_READ, *code),
        CaError::NotACertificate => EXIT_CA_NOT_A_CERTIFICATE,
        CaError::Hash { code, .. } => super::exit_code(EXIT_CA_HASH, Some(*code)),
        CaError::Duplicate(_) => EXIT_CA_DUPLICATE,
        CaError::Fingerprint { .. } => EXIT_CA_FINGERPRINT,
        CaError::NotCa => EXIT_CA_NOT_CA,
        CaError::NoNameConstraints => EXIT_CA_NO_CONSTRAINTS,
        CaError::NotCritical => EXIT_CA_NOT_CRITICAL,
        CaError::WrongConstraints(_) => EXIT_CA_WRONG_CONSTRAINTS,
        CaError::Import { code, .. } => super::exit_code(EXIT_CA_IMPORT, *code),
    }
}

/// The message for a failed check, as trust-ca.ps1 words it.
pub fn error_text(error: &CaError) -> String {
    match error {
        CaError::Read { text, .. } => format!("The certificate file could not be read: {text}."),
        CaError::NotACertificate => "The file is not a certificate.".to_string(),
        CaError::Hash { text, .. } => format!("Windows could not compute the certificate's fingerprint: {text}."),
        CaError::Duplicate(kind) => {
            format!(
                "The CA has two {kind} extensions: programs may read different ones. Do not trust this certificate."
            )
        }
        CaError::Fingerprint { actual, expected } => {
            format!("Fingerprint mismatch: the file is {actual}, expected {expected}. Do not trust this certificate.")
        }
        CaError::NotCa => "This is not a CA certificate.".to_string(),
        CaError::NoNameConstraints => "The CA has no name-constraints extension.".to_string(),
        CaError::NotCritical => "The CA's name-constraints extension is not critical.".to_string(),
        CaError::WrongConstraints(found) => {
            format!("The CA's name constraints are not exactly 'permitted: DNS actual.battle.net' (found {found}).")
        }
        CaError::Import { text, .. } => format!("Windows did not import the certificate: {text}."),
    }
}

/// What the status line says after the helper. (The window has run the same checks before it asked for
/// administrator rights, so a check that fails only in the helper means the file changed in between.)
pub fn message(outcome: &Outcome) -> String {
    let code = match outcome {
        Outcome::Cancelled => return "Nothing was changed (the administrator prompt was cancelled).".to_string(),
        Outcome::Failed(e) => return format!("The administrator helper could not be started: {e}"),
        Outcome::Exit(code) => *code,
    };
    let (result, error) = split_code(code);
    let why = because(error);
    match result {
        EXIT_OK => "The CA is trusted on this PC, limited to DNS actual.battle.net.".to_string(),
        EXIT_CA_READ => {
            format!("The certificate file could not be read by the administrator helper{why}. Nothing was imported.")
        }
        EXIT_CA_HASH => format!(
            "Windows could not compute the certificate's fingerprint in the administrator helper{why}. Nothing was \
             imported."
        ),
        EXIT_CA_IMPORT => format!("Windows did not import the certificate{why}. Nothing was changed."),
        EXIT_CA_NOT_A_CERTIFICATE..=EXIT_CA_WRONG_CONSTRAINTS | EXIT_CA_DUPLICATE => {
            format!("The administrator helper refused the certificate (code {result}): nothing was imported.")
        }
        _ => unexpected(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs;

    // Test CA certificates (DER as base64). Subject CN=Launcher Test Root CA; the private keys do not exist.
    /// basicConstraints critical CA:TRUE pathlen:0; nameConstraints critical permitted DNS:actual.battle.net
    const GOOD: &str = "MIIBjzCCATWgAwIBAgIUB4saMwQIHQJErZE9WDqvHSV3R5AwCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIxOTE2MjExOVoYDzIxMjYxMTI1MTYyMTE5WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQQue2eS0Tc/RtcBM2k1PLXvMCwJd6V+D40/TySQj2ffjjrEzPgZYDzY6TTZL+x5DxB2PHjZMiHurwAWJtl8rpjo0swSTASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAjBgNVHR4BAf8EGTAXoBUwE4IRYWN0dWFsLmJhdHRsZS5uZXQwCgYIKoZIzj0EAwIDSAAwRQIgGjytIk4rtnxzGS0FHdCaKBox3SwcYvV9dpOu9qZBOm0CIQDF+EPaGKXVxOjiNbOXgcb04hxSMuMgMACHI9F1XtvOqA==";
    const GOOD_SHA256: &str = "1466B10ADB1D817248C88B44C867140FE0C109EFF3AEF7BFBA293D27448E4F01";
    /// as GOOD, plus an excluded subtree DNS:bad.actual.battle.net
    const EXCLUDED: &str = "MIIBqTCCAVCgAwIBAgIUMQbVhATl2L2/9pHVrlN53gNxmKQwCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIxOTE2MjExOVoYDzIxMjYxMTI1MTYyMTE5WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARGozImgfl60YLr6osGwvSSMfNl4xaHWqyTTU+szRArrcgag4ydKRlYhZbuJ8ueDR6WXRUYDywoPGbtZhI4NmLio2YwZDASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjA+BgNVHR4BAf8ENDAyoBUwE4IRYWN0dWFsLmJhdHRsZS5uZXShGTAXghViYWQuYWN0dWFsLmJhdHRsZS5uZXQwCgYIKoZIzj0EAwIDRwAwRAIgE0WooqdnEpuU9I/UbtbjXGQzRvFuHNEmGCzUBTytsDMCIAOFxV6zyetcuaB9n0nqgADCT5f47zoztK79w4a7SuaB";
    const EXCLUDED_SHA256: &str = "36106535B8A820F80BE202C2EFBA5A302053933EF2BD3745EC6B30548B015FE8";
    /// as GOOD, plus a second permitted subtree DNS:example.com
    const EXTRA: &str = "MIIBnTCCAUSgAwIBAgIUANLmfR/vh518yQ0ZmzNez5BbYpowCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIxOTE2MjExOVoYDzIxMjYxMTI1MTYyMTE5WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQsg+j1tCqw89Zl0NYNQn744XLazp17YA3aCSHKcaJ0n7ghxtYtFEiN2bgW/c32rH9TZwZuLGKtWQym4m7LJJT8o1owWDASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAyBgNVHR4BAf8EKDAmoCQwE4IRYWN0dWFsLmJhdHRsZS5uZXQwDYILZXhhbXBsZS5jb20wCgYIKoZIzj0EAwIDRwAwRAIgXa28ordAf0YgXQ6wH6Ag3vuzJgsBBH53hpiffUhGDcgCIDbM5Y18BmA4akEQiVLqnyqONIB/CLGUVeW0QswJdrR+";
    const EXTRA_SHA256: &str = "8591BA6D00608D35FAC4D3F869E155856AADA362DD9DB471977344BF2FC808D0";
    /// as GOOD, but the name-constraints extension is not critical
    const NOT_CRITICAL: &str = "MIIBjDCCATKgAwIBAgIUfUgnxQ64Ffkub858hgP/pxGgkgowCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIxOTE2MjExOVoYDzIxMjYxMTI1MTYyMTE5WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATcct9wpDeQ5oWPOfuidQPE+Ow+/QkEmvnhEJncuCoYzw6OWAa5ETzbQF0nZrKV0EXLSqZTT0KRtoYUXvdjNl/Xo0gwRjASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAgBgNVHR4EGTAXoBUwE4IRYWN0dWFsLmJhdHRsZS5uZXQwCgYIKoZIzj0EAwIDSAAwRQIgQJbLc8zsDbmayb2N87MXIQk0GfsrYEQfuyHUWHoQlyQCIQC7ggzMfmWzVULCWF+YF+Q/q3JDLonlJOTJcF+z3gqVkg==";
    const NOT_CRITICAL_SHA256: &str = "89F4BC798D0C254872C7F41E3F1B60D5B906833825E7EA90BCDDA90BCA4457DC";
    /// a CA without any name constraints
    const NO_CONSTRAINTS: &str = "MIIBajCCARCgAwIBAgIUGJJ+CrBKsrbG8bZfZAhd+b7bWwgwCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIxOTE2MjExOVoYDzIxMjYxMTI1MTYyMTE5WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAR87iIkuBAD8KbDraqtCoeVa5HxNzGFf3pN5J6Nii+vssH6Osi6sfOJhOioAiGoKJXPuLNP/Xbl2fl0M6B4v9UToyYwJDASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAKBggqhkjOPQQDAgNIADBFAiEAouk50dyG0tRIwVZF2ZI1M2qJlN/Say1VBX4PGAw7ZEsCIDcabMu5jmerX9I9XrLGGilsA+s6SnYkUWEdsNAaBWxZ";
    const NO_CONSTRAINTS_SHA256: &str = "5A97364ADA5F9C43DBCF5348FBFE0ED6DECB0887FA53ACD066D532047FA416DE";
    /// basicConstraints critical CA:FALSE, with GOOD's name constraints
    const NOT_CA: &str = "MIIBiTCCAS+gAwIBAgIUU5lHe14h+DYGFLQSBBn/9Z0B1v0wCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIxOTE2MjExOVoYDzIxMjYxMTI1MTYyMTE5WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASjsWL5+2k8+ZpgI2LAom1CMY0m1h1Q5grPKV4kd4AkIWIiX1wflIhq2qISjv3wmXbyUMSqpSK4aw+JMrI/nnndo0UwQzAMBgNVHRMBAf8EAjAAMA4GA1UdDwEB/wQEAwIBBjAjBgNVHR4BAf8EGTAXoBUwE4IRYWN0dWFsLmJhdHRsZS5uZXQwCgYIKoZIzj0EAwIDSAAwRQIhANqqCCD/PW0YWKx5KWKn0wI+RVeMDkCN45m/S2ot5RqrAiBUdvOaKPI3VM1wJMSdAhNMj2ZfZKC23l/oHapwP6GOhw==";
    const NOT_CA_SHA256: &str = "CA3A9BB3AE405C54BBBE563E09CBD90B945D49B16C19BB36D818003E3E0AE882";
    /// as GOOD, with a second basicConstraints extension (OpenSSL 1.1.1's `req -addext` beside the config's)
    const DUP_BASIC: &str = "MIIBozCCAUmgAwIBAgIUOQkJ+828yfF6H8MySV2cYoDZPOswCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIyMDIwMjg1NFoYDzIxMjYxMTI2MjAyODU0WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARJL+KX0SWKEbjpkntPHnefRdmhr9UdOdbAEbl3JSZ5P1ULObi70zF0WWAD/SUY5kV9atNjHW9Iv4zWwYCJdvtro18wXTASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAjBgNVHR4BAf8EGTAXoBUwE4IRYWN0dWFsLmJhdHRsZS5uZXQwEgYDVR0TAQH/BAgwBgEB/wIBADAKBggqhkjOPQQDAgNIADBFAiEAyiPMg/eS/4a3QkTl3T7bToyhd90gqbSCr2bCCfdcNJ0CIGKxTbz1SJPVs7mBHA4ykHGZZEOrMBVSb5I5x97R4MVq";
    const DUP_BASIC_SHA256: &str = "C398AAD79B3DAF6B88BB87C35718DBD00FA2CA1E2A059BE1207B54BF4D67701C";
    /// as GOOD, with a second, identical name-constraints extension
    const DUP_NC: &str = "MIIBtTCCAVqgAwIBAgIUUaBLFkSo5dctKPOPVmM8wDLKZf4wCgYIKoZIzj0EAwIwIDEeMBwGA1UEAwwVTGF1bmNoZXIgVGVzdCBSb290IENBMCAXDTI2MTIyMDIwMjg1NFoYDzIxMjYxMTI2MjAyODU0WjAgMR4wHAYDVQQDDBVMYXVuY2hlciBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQwGNu2M852J/Ykm3QIMNKu0gxet3kpi6XeyLu3ZkdRp2IousCzo4TBKNAnyPSPzkQ4pIUlbhVN9oDqPuEbYRSRo3AwbjASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAjBgNVHR4BAf8EGTAXoBUwE4IRYWN0dWFsLmJhdHRsZS5uZXQwIwYDVR0eAQH/BBkwF6AVMBOCEWFjdHVhbC5iYXR0bGUubmV0MAoGCCqGSM49BAMCA0kAMEYCIQCA5ac6dTcm9tkQKcpHNmN6/6Ezo9TSc+EBfHwpl5jN7QIhAM5BZug0QJe6D9UUyNhFdZmEih3590n1zLVUKuHbgAYk";
    const DUP_NC_SHA256: &str = "20DDA64E18401FD7F02327A78A1459C8F7BFF472906D504101B3D885C1339457";

    fn der(base64: &str) -> Vec<u8> {
        base64_decode(base64).unwrap()
    }

    /// The certificate as a PEM file's bytes, 64 characters per line.
    fn pem(base64: &str, line_end: &str) -> Vec<u8> {
        let mut text = format!("-----BEGIN CERTIFICATE-----{line_end}");
        for chunk in base64.as_bytes().chunks(64) {
            text.push_str(std::str::from_utf8(chunk).unwrap());
            text.push_str(line_end);
        }
        text.push_str(&format!("-----END CERTIFICATE-----{line_end}"));
        text.into_bytes()
    }

    #[test]
    fn sha256_is_the_real_one() {
        let abc = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert_eq!(hex(&sha256(b"abc").unwrap()), abc);
        assert_eq!(hex(&sha256(&der(GOOD)).unwrap()), GOOD_SHA256);
    }

    #[test]
    fn base64_is_decoded_and_anything_else_is_refused() {
        assert_eq!(base64_decode("TWFu"), Some(b"Man".to_vec()));
        assert_eq!(base64_decode("TWE="), Some(b"Ma".to_vec()));
        assert_eq!(base64_decode("TQ=="), Some(b"M".to_vec()));
        assert_eq!(base64_decode("TW\r\nFu \t"), Some(b"Man".to_vec()));
        assert_eq!(base64_decode(""), Some(Vec::new()));
        assert_eq!(base64_decode("TW*u"), None);
        assert_eq!(der(GOOD).len(), 403);
    }

    #[test]
    fn a_certificate_file_may_be_der_or_pem() {
        let good = der(GOOD);
        assert_eq!(der_of(&good), Some(good.clone()));
        assert_eq!(der_of(&pem(GOOD, "\n")), Some(good.clone()));
        assert_eq!(der_of(&pem(GOOD, "\r\n")), Some(good.clone()));
        let with_text_before = [b"subject=CN = Launcher Test Root CA\n".to_vec(), pem(GOOD, "\n")].concat();
        assert_eq!(der_of(&with_text_before), Some(good));
        assert_eq!(der_of(b"-----BEGIN CERTIFICATE-----\nTWFu\n"), None); // no END line
    }

    #[test]
    fn fingerprints_are_compared_without_colons_spaces_and_case() {
        assert_eq!(normalize_fingerprint("14:66:b1 0a\t\r\n"), "1466B10A");
        let good = der(GOOD);
        let with_colons: Vec<String> = GOOD_SHA256
            .as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).into_owned())
            .collect();
        for fingerprint in [
            GOOD_SHA256.to_string(),
            GOOD_SHA256.to_ascii_lowercase(),
            with_colons.join(":"),
            format!("  {GOOD_SHA256} "),
        ] {
            assert_eq!(check(&good, &fingerprint), Ok(()), "{fingerprint}");
        }
    }

    #[test]
    fn the_good_ca_passes_as_der_and_as_pem() {
        assert_eq!(check(&der(GOOD), GOOD_SHA256), Ok(()));
        assert_eq!(check(&der_of(&pem(GOOD, "\r\n")).unwrap(), GOOD_SHA256), Ok(()));
    }

    #[test]
    fn a_wrong_fingerprint_is_refused_first() {
        let expected = EXTRA_SHA256.to_ascii_lowercase();
        assert_eq!(
            check(&der(GOOD), &expected),
            Err(CaError::Fingerprint {
                actual: GOOD_SHA256.to_string(),
                expected: EXTRA_SHA256.to_string()
            })
        );
        // also for a certificate that would fail a later check
        assert!(matches!(
            check(&der(NOT_CA), GOOD_SHA256),
            Err(CaError::Fingerprint { .. })
        ));
        assert!(matches!(check(&der(GOOD), ""), Err(CaError::Fingerprint { .. })));
    }

    #[test]
    fn name_constraints_must_be_exactly_the_one_permitted_name() {
        assert!(
            matches!(check(&der(EXCLUDED), EXCLUDED_SHA256), Err(CaError::WrongConstraints(found)) if found.starts_with("3032A015"))
        );
        assert!(
            matches!(check(&der(EXTRA), EXTRA_SHA256), Err(CaError::WrongConstraints(found)) if found.starts_with("3026A024"))
        );
        assert_eq!(
            check(&der(NOT_CRITICAL), NOT_CRITICAL_SHA256),
            Err(CaError::NotCritical)
        );
        assert_eq!(
            check(&der(NO_CONSTRAINTS), NO_CONSTRAINTS_SHA256),
            Err(CaError::NoNameConstraints)
        );
    }

    #[test]
    fn a_ca_with_two_extensions_of_a_kind_is_refused() {
        assert_eq!(
            check(&der(DUP_BASIC), DUP_BASIC_SHA256),
            Err(CaError::Duplicate("basicConstraints"))
        );
        assert_eq!(
            check(&der(DUP_NC), DUP_NC_SHA256),
            Err(CaError::Duplicate("name-constraints"))
        );
        let dir = TempDir::new();
        let file = dir.path().join("dup.crt");
        fs::write(&file, der(DUP_NC)).unwrap();
        assert_eq!(run_into(&file, DUP_NC_SHA256, Store::Memory), EXIT_CA_DUPLICATE);
    }

    #[test]
    fn an_ntstatus_becomes_the_windows_error_it_stands_for() {
        use windows::Win32::Foundation::NTSTATUS;
        // STATUS_INVALID_PARAMETER -> ERROR_INVALID_PARAMETER: small enough to be packed into an exit code
        assert_eq!(unsafe { RtlNtStatusToDosError(NTSTATUS(0xC000_000Du32 as i32)) }, 87);
    }

    #[test]
    fn a_certificate_that_is_not_a_ca_is_refused() {
        assert_eq!(check(&der(NOT_CA), NOT_CA_SHA256), Err(CaError::NotCa));
    }

    #[test]
    fn a_file_that_is_no_certificate_is_refused_before_its_fingerprint_is_looked_at() {
        let junk = b"this is not a certificate".to_vec();
        let its_fingerprint = hex(&sha256(&junk).unwrap());
        assert_eq!(check(&junk, &its_fingerprint), Err(CaError::NotACertificate));
        let mut cut = der(GOOD);
        cut.truncate(200);
        assert_eq!(check(&cut, GOOD_SHA256), Err(CaError::NotACertificate));
    }

    #[test]
    fn a_file_is_read_once_and_checked() {
        let dir = TempDir::new();
        let file = dir.path().join("forever_root_ca.crt");
        fs::write(&file, pem(GOOD, "\n")).unwrap();
        assert_eq!(check_file(&file, GOOD_SHA256), Ok(der(GOOD)));
        match check_file(&dir.path().join("missing.crt"), GOOD_SHA256) {
            Err(CaError::Read { code, text }) => {
                assert_eq!(code, Some(2)); // ERROR_FILE_NOT_FOUND
                assert!(text.ends_with("(os error 2)"), "{text}");
            }
            other => panic!("{other:?}"),
        }
        fs::write(&file, b"-----BEGIN CERTIFICATE-----\n***\n-----END CERTIFICATE-----\n").unwrap();
        assert_eq!(check_file(&file, GOOD_SHA256), Err(CaError::NotACertificate));
    }

    #[test]
    fn the_checked_bytes_can_be_added_to_a_store() {
        // a store in memory only: no test may import into a real store
        assert_eq!(import(&der(GOOD), Store::Memory), Ok(()));
        assert!(matches!(
            import(b"this is not a certificate", Store::Memory),
            Err(CaError::Import { .. })
        ));
    }

    #[test]
    fn the_helper_refuses_before_it_imports() {
        // into a store in memory only: even a check that wrongly passed could not reach LocalMachine\Root
        let dir = TempDir::new();
        let good = dir.path().join("good.crt");
        fs::write(&good, pem(GOOD, "\n")).unwrap();
        assert_eq!(run_into(&good, EXTRA_SHA256, Store::Memory), EXIT_CA_FINGERPRINT);
        let not_ca = dir.path().join("not-ca.crt");
        fs::write(&not_ca, der(NOT_CA)).unwrap();
        assert_eq!(run_into(&not_ca, NOT_CA_SHA256, Store::Memory), EXIT_CA_NOT_CA);
        let extra = dir.path().join("extra.crt");
        fs::write(&extra, der(EXTRA)).unwrap();
        assert_eq!(run_into(&extra, EXTRA_SHA256, Store::Memory), EXIT_CA_WRONG_CONSTRAINTS);
        assert_eq!(
            split_code(run_into(&dir.path().join("missing.crt"), GOOD_SHA256, Store::Memory)),
            (EXIT_CA_READ, Some(2)) // the file is not there: Windows' error travels with the code
        );
    }

    #[test]
    fn the_helper_imports_a_certificate_that_passes() {
        // into a store in memory: no test imports into a real store
        let dir = TempDir::new();
        let good = dir.path().join("good.crt");
        fs::write(&good, pem(GOOD, "\n")).unwrap();
        assert_eq!(run_into(&good, GOOD_SHA256, Store::Memory), EXIT_OK);
    }

    #[test]
    fn every_error_has_its_exit_code_and_trust_ca_ps1s_message() {
        let mismatch = CaError::Fingerprint {
            actual: "AA".into(),
            expected: "BB".into(),
        };
        let cases = [
            (
                CaError::Read {
                    code: Some(5),
                    text: "denied (os error 5)".into(),
                },
                EXIT_CA_READ + 5 * 256,
                "The certificate file could not be read: denied (os error 5).",
            ),
            (CaError::NotACertificate, EXIT_CA_NOT_A_CERTIFICATE, "not a certificate"),
            (
                CaError::Hash {
                    code: 87,
                    text: "bad (os error 87)".into(),
                },
                EXIT_CA_HASH + 87 * 256,
                "Windows could not compute the certificate's fingerprint: bad (os error 87).",
            ),
            (
                CaError::Duplicate("name-constraints"),
                EXIT_CA_DUPLICATE,
                "The CA has two name-constraints extensions: programs may read different ones. Do not trust this \
                 certificate.",
            ),
            (
                mismatch,
                EXIT_CA_FINGERPRINT,
                "Fingerprint mismatch: the file is AA, expected BB. Do not trust this certificate.",
            ),
            (CaError::NotCa, EXIT_CA_NOT_CA, "This is not a CA certificate."),
            (
                CaError::NoNameConstraints,
                EXIT_CA_NO_CONSTRAINTS,
                "The CA has no name-constraints extension.",
            ),
            (
                CaError::NotCritical,
                EXIT_CA_NOT_CRITICAL,
                "The CA's name-constraints extension is not critical.",
            ),
            (
                CaError::WrongConstraints("30".into()),
                EXIT_CA_WRONG_CONSTRAINTS,
                "The CA's name constraints are not exactly 'permitted: DNS actual.battle.net' (found 30).",
            ),
            (
                CaError::Import {
                    code: None,
                    text: "refused".into(),
                },
                EXIT_CA_IMPORT,
                "Windows did not import the certificate: refused.",
            ),
        ];
        for (error, code, text) in cases {
            assert_eq!(exit_code(&error), code, "{error:?}");
            assert!(error_text(&error).contains(text), "{error:?}: {}", error_text(&error));
        }
    }

    #[test]
    fn the_window_gets_a_message_for_every_outcome() {
        assert!(message(&Outcome::Exit(EXIT_OK)).contains("is trusted on this PC"));
        assert!(message(&Outcome::Cancelled).contains("Nothing was changed"));
        assert!(message(&Outcome::Exit(EXIT_CA_IMPORT)).contains("did not import"));
        assert!(message(&Outcome::Exit(EXIT_CA_FINGERPRINT)).contains("code 22"));
        assert!(message(&Outcome::Failed("no".into())).contains("could not be started: no"));
    }

    #[test]
    fn the_helper_gets_a_local_copy_of_exactly_the_checked_bytes() {
        // the picked file may be on a mapped network drive, which the elevated helper does not see
        let picked = TempDir::new();
        let file = picked.path().join("forever_root_ca.crt");
        fs::write(&file, pem(GOOD, "\r\n")).unwrap();
        let checked = check_file(&file, GOOD_SHA256).unwrap();

        let temp = TempDir::new(); // stands in for %TEMP%
        let copy = HelperCopy::write_in(temp.path(), &checked).unwrap();
        assert!(copy.path().is_absolute() && copy.path().parent() == Some(temp.path()));
        assert_eq!(fs::read(copy.path()).unwrap(), checked);
        // the helper reads the copy and checks it again: it passes, and with another fingerprint it is refused
        assert_eq!(run_into(copy.path(), GOOD_SHA256, Store::Memory), EXIT_OK);
        assert_eq!(run_into(copy.path(), EXTRA_SHA256, Store::Memory), EXIT_CA_FINGERPRINT);
    }

    #[test]
    fn every_copy_has_its_own_name_and_is_removed_when_dropped() {
        let temp = TempDir::new();
        let copies: Vec<HelperCopy> = (0..5)
            .map(|_| HelperCopy::write_in(temp.path(), b"der bytes").unwrap())
            .collect();
        let mut paths: Vec<PathBuf> = copies.iter().map(|copy| copy.path().to_path_buf()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 5);
        assert!(paths.iter().all(|path| path.is_file()));
        drop(copies);
        assert!(paths.iter().all(|path| !path.exists()));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
        // a folder that cannot take the copy: an error, and nothing is left behind
        assert!(HelperCopy::write_in(&temp.path().join("missing"), b"der bytes").is_err());
    }

    #[test]
    fn the_helpers_failures_carry_windows_text() {
        let os = |n: i32| io::Error::from_raw_os_error(n).to_string();
        let say = |code: i32| message(&Outcome::Exit(code));
        assert_eq!(
            say(super::super::exit_code(EXIT_CA_READ, Some(5))),
            format!(
                "The certificate file could not be read by the administrator helper: {}. Nothing was imported.",
                os(5)
            )
        );
        assert_eq!(
            say(super::super::exit_code(EXIT_CA_HASH, Some(87))),
            format!(
                "Windows could not compute the certificate's fingerprint in the administrator helper: {}. Nothing was \
                 imported.",
                os(87)
            )
        );
        assert_eq!(
            say(super::super::exit_code(EXIT_CA_IMPORT, Some(5))),
            format!(
                "Windows did not import the certificate: {}. Nothing was changed.",
                os(5)
            )
        );
        assert_eq!(
            say(EXIT_CA_IMPORT),
            "Windows did not import the certificate. Nothing was changed."
        );
        assert!(say(EXIT_CA_DUPLICATE).contains("refused the certificate (code 29)"));
        assert_eq!(say(99), "The administrator helper ended with code 0x00000063.");
    }
}
