//! Embedded pacman-style package manager.
//!
//! The OS has no disk, so the repository index and installed database live in
//! kernel data and RAM. The command line mirrors pacman's common operations:
//! `-Sy`, `-Ss`, `-Si`, `-S`, `-R`, `-Q`, `-Qi`, and `-Ql`.
//!
//! Packages carry dependencies, checksums, file lists, and sizes. Installs
//! resolve dependencies, verify the payload checksum, enforce a simulated
//! disk budget, and register installed files in the file database.

use core::ptr::addr_of_mut;

use crate::serial_println;

/// Application payloads that the desktop knows how to launch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum App {
    Firefox,
    Notes,
}

#[derive(Clone, Copy)]
pub struct Spec {
    pub name: &'static str,
    pub version: &'static str,
    pub description: &'static str,
    pub depends: &'static [&'static str],
    pub aliases: &'static [&'static str],
    pub files: &'static [&'static str],
    pub size_kb: u32,
    pub payload: &'static str,
    pub checksum: u32,
    pub app: Option<App>,
}

const fn fnv1a(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut hash = 0x811C_9DC5u32;
    let mut index = 0;
    while index < bytes.len() {
        hash ^= bytes[index] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        index += 1;
    }
    hash
}

const FIREFOX_PAYLOAD: &str = "firefox-128.0-1-x86_64";
const NOTES_PAYLOAD: &str = "notes-1.0-1-x86_64";
const NETBASE_PAYLOAD: &str = "netbase-1.0-1-x86_64";

/// Repository order: user applications first, then support libraries.
pub const SPECS: [Spec; 3] = [
    Spec {
        name: "firefox",
        version: "128.0-1",
        description: "Default web browser",
        depends: &["netbase"],
        aliases: &["browser"],
        files: &[
            "/usr/bin/firefox",
            "/usr/share/firefox/start.html",
            "/usr/share/applications/firefox.desktop",
        ],
        size_kb: 45_056,
        payload: FIREFOX_PAYLOAD,
        checksum: fnv1a(FIREFOX_PAYLOAD),
        app: Some(App::Firefox),
    },
    Spec {
        name: "notes",
        version: "1.0-1",
        description: "Simple text notes",
        depends: &[],
        aliases: &[],
        files: &["/usr/bin/notes", "/usr/share/applications/notes.desktop"],
        size_kb: 1_024,
        payload: NOTES_PAYLOAD,
        checksum: fnv1a(NOTES_PAYLOAD),
        app: Some(App::Notes),
    },
    Spec {
        name: "netbase",
        version: "1.0-1",
        description: "Network stack support",
        depends: &[],
        aliases: &[],
        files: &["/usr/lib/libnet.so", "/etc/net.conf"],
        size_kb: 4_096,
        payload: NETBASE_PAYLOAD,
        checksum: fnv1a(NETBASE_PAYLOAD),
        app: None,
    },
];

/// Simulated root filesystem capacity.
pub const DISK_CAPACITY_KB: u32 = 131_072;

const MAX_FILES: usize = 16;
const MAX_RESOLVE: usize = 8;

#[derive(Clone, Copy)]
struct FileEntry {
    path: &'static str,
    owner: &'static str,
    used: bool,
}

const EMPTY_FILE: FileEntry = FileEntry {
    path: "",
    owner: "",
    used: false,
};

struct State {
    installed: [bool; SPECS.len()],
    files: [FileEntry; MAX_FILES],
    synced: bool,
}

static mut STATE: State = State {
    installed: [false; SPECS.len()],
    files: [EMPTY_FILE; MAX_FILES],
    synced: false,
};

fn state() -> &'static mut State {
    unsafe { &mut *addr_of_mut!(STATE) }
}

#[derive(Clone, Copy)]
pub enum Error {
    NotFound,
    AlreadyInstalled,
    NotInstalled,
    MissingDependency(&'static str),
    RequiredBy(&'static str),
    Checksum(&'static str),
    DiskFull,
    FileTableFull,
}

#[derive(Clone, Copy)]
pub struct Report {
    pub packages: [usize; MAX_RESOLVE],
    pub count: usize,
    pub total_kb: u32,
}

const EMPTY_REPORT: Report = Report {
    packages: [0; MAX_RESOLVE],
    count: 0,
    total_kb: 0,
};

/// Reset the database and install the default package set through the same
/// code path as `pacman -S --noconfirm firefox`.
pub fn init() {
    let state = state();
    state.installed = [false; SPECS.len()];
    state.files = [EMPTY_FILE; MAX_FILES];
    state.synced = true;
    serial_println!("PACMAN: synchronized core database");
    match install("firefox") {
        Ok(report) => {
            serial_println!("PACMAN: bootstrap installed {} package(s)", report.count);
        }
        Err(_) => serial_println!("PACMAN: bootstrap failed"),
    }
}

pub fn find(name: &str) -> Option<usize> {
    for (index, spec) in SPECS.iter().enumerate() {
        if spec.name.eq_ignore_ascii_case(name) {
            return Some(index);
        }
        for alias in spec.aliases {
            if alias.eq_ignore_ascii_case(name) {
                return Some(index);
            }
        }
    }
    None
}

pub fn installed(index: usize) -> bool {
    state().installed[index]
}

pub fn installed_count() -> usize {
    state().installed.iter().filter(|&&flag| flag).count()
}

pub fn installed_kb() -> u32 {
    let mut total = 0;
    for (index, spec) in SPECS.iter().enumerate() {
        if state().installed[index] {
            total += spec.size_kb;
        }
    }
    total
}

pub fn app_installed(app: App) -> bool {
    for (index, spec) in SPECS.iter().enumerate() {
        if spec.app == Some(app) && state().installed[index] {
            return true;
        }
    }
    false
}

pub fn synced() -> bool {
    state().synced
}

pub fn sync() {
    state().synced = true;
}

/// Resolve a package and all missing dependencies without installing anything.
pub fn resolve(name: &str) -> Result<Report, Error> {
    let target = find(name).ok_or(Error::NotFound)?;
    if installed(target) {
        return Err(Error::AlreadyInstalled);
    }
    let mut report = EMPTY_REPORT;
    collect(target, &mut report, 0)?;
    if installed_kb() + report.total_kb > DISK_CAPACITY_KB {
        return Err(Error::DiskFull);
    }
    let free_slots = state().files.iter().filter(|file| !file.used).count();
    if free_slots < report.count * 4 {
        return Err(Error::FileTableFull);
    }
    Ok(report)
}

fn collect(index: usize, report: &mut Report, depth: usize) -> Result<(), Error> {
    if installed(index) || report.packages[..report.count].contains(&index) {
        return Ok(());
    }
    if depth >= MAX_RESOLVE {
        return Err(Error::FileTableFull);
    }
    for &dependency in SPECS[index].depends {
        let dependency_index = find(dependency).ok_or(Error::MissingDependency(dependency))?;
        collect(dependency_index, report, depth + 1)?;
    }
    if report.count >= MAX_RESOLVE {
        return Err(Error::FileTableFull);
    }
    report.packages[report.count] = index;
    report.count += 1;
    report.total_kb += SPECS[index].size_kb;
    Ok(())
}

/// Install a package and its missing dependencies.
pub fn install(name: &str) -> Result<Report, Error> {
    let report = resolve(name)?;
    for index in 0..report.count {
        let spec = &SPECS[report.packages[index]];
        if fnv1a(spec.payload) != spec.checksum {
            return Err(Error::Checksum(spec.name));
        }
    }
    for index in 0..report.count {
        let package = report.packages[index];
        add_files(package);
        state().installed[package] = true;
        serial_println!(
            "PACMAN: installed {} {}",
            SPECS[package].name,
            SPECS[package].version
        );
    }
    Ok(report)
}

/// Remove one package. Dependencies are never removed automatically.
pub fn remove(name: &str) -> Result<(), Error> {
    let index = find(name).ok_or(Error::NotFound)?;
    if !installed(index) {
        return Err(Error::NotInstalled);
    }
    if let Some(dependent) = required_by(name) {
        return Err(Error::RequiredBy(dependent));
    }
    state().installed[index] = false;
    remove_files(SPECS[index].name);
    serial_println!(
        "PACMAN: removed {} {}",
        SPECS[index].name,
        SPECS[index].version
    );
    Ok(())
}

/// Return the name of an installed package that depends on `name`.
pub fn required_by(name: &str) -> Option<&'static str> {
    for (index, spec) in SPECS.iter().enumerate() {
        if !state().installed[index] {
            continue;
        }
        for &dependency in spec.depends {
            if dependency.eq_ignore_ascii_case(name) {
                return Some(spec.name);
            }
        }
    }
    None
}

pub fn file_count() -> usize {
    state().files.iter().filter(|file| file.used).count()
}

/// Return the `(path, owner)` pair of an installed file slot.
pub fn file(index: usize) -> Option<(&'static str, &'static str)> {
    let file = state().files[index];
    if file.used {
        Some((file.path, file.owner))
    } else {
        None
    }
}

fn add_files(package: usize) {
    let spec = &SPECS[package];
    for &path in spec.files {
        for slot in state().files.iter_mut() {
            if !slot.used {
                *slot = FileEntry {
                    path,
                    owner: spec.name,
                    used: true,
                };
                break;
            }
        }
    }
}

fn remove_files(owner: &str) {
    for slot in state().files.iter_mut() {
        if slot.used && slot.owner.eq_ignore_ascii_case(owner) {
            slot.used = false;
        }
    }
}
