//! HTTP-backed pacman-style package manager.
//!
//! The repository index (`repo.toml`) and package archives are downloaded over
//! the smoltcp TCP stack. Packages are uncompressed ustar archives, so they can
//! be verified and unpacked entirely in memory with `sha2` and `tar-no-std`.
//! Installed files live in the RAM VFS and the installed database is kept in
//! memory plus `/var/lib/pacman/local`.
//!
//! Supported command line operations (driven from `desktop.rs`):
//! `-Sy`, `-Ss`, `-Si`, `-S`, `-R`, `-Q`, `-Qi`, `-Ql`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use sha2::{Digest, Sha256};
use spin::Mutex;
use tar_no_std::TarArchiveRef;

use crate::net;
use crate::serial_println;
use crate::vfs;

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

/// Static catalog used by the graphical package manager. The repository index
/// supplies the authoritative metadata for command-line installs.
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
            "/etc/profile.d/browser.sh",
            "/etc/xdg/mimeapps.list",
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
        description: "Network support files",
        depends: &[],
        aliases: &[],
        files: &["/usr/lib/libnet.so", "/etc/net.conf"],
        size_kb: 64,
        payload: NETBASE_PAYLOAD,
        checksum: fnv1a(NETBASE_PAYLOAD),
        app: None,
    },
];

const DEFAULT_SERVER: &str = "http://10.0.2.2:8000";

#[derive(Clone, Default)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub description: String,
    pub depends: Vec<String>,
    pub files: Vec<String>,
    pub size_kb: u64,
    pub url: String,
    pub sha256: String,
}

#[derive(Clone)]
struct Installed {
    version: String,
    files: Vec<String>,
}

struct State {
    packages: Vec<Package>,
    installed: BTreeMap<String, Installed>,
    base_url: String,
    synced: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    packages: Vec::new(),
    installed: BTreeMap::new(),
    base_url: String::new(),
    synced: false,
});

#[derive(Clone, Debug)]
pub enum Error {
    NotFound,
    AlreadyInstalled,
    NotInstalled,
    MissingDependency(String),
    RequiredBy(String),
    Checksum(String),
    Network(String),
    BadArchive(String),
    RepoNotSynced,
}

impl Error {
    pub fn message(&self) -> String {
        match self {
            Error::NotFound => "package not found in repository".to_string(),
            Error::AlreadyInstalled => "package is already installed".to_string(),
            Error::NotInstalled => "package is not installed".to_string(),
            Error::MissingDependency(name) => format!("missing dependency: {}", name),
            Error::RequiredBy(name) => format!("required by: {}", name),
            Error::Checksum(name) => format!("checksum failed: {}", name),
            Error::Network(message) => format!("network error: {}", message),
            Error::BadArchive(message) => format!("bad package archive: {}", message),
            Error::RepoNotSynced => "repository not synced. run 'pacman -sy'.".to_string(),
        }
    }
}

fn state() -> spin::MutexGuard<'static, State> {
    STATE.lock()
}

/// Read the repository server from `/etc/pacman.conf`.
pub fn repo_base_url() -> String {
    if let Ok(text) = vfs::read_string("/etc/pacman.conf") {
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("Server") {
                if let Some((_, value)) = rest.split_once('=') {
                    let value = value.trim();
                    if value.starts_with("http://") {
                        return value.trim_end_matches('/').to_string();
                    }
                }
            }
        }
    }
    DEFAULT_SERVER.to_string()
}

/// Override the repository server in `/etc/pacman.conf`.
pub fn set_repo_base_url(url: &str) -> bool {
    if !url.starts_with("http://") {
        return false;
    }
    let url = url.trim_end_matches('/');
    let config = format!(
        "[options]\nArchitecture = x86_64\n\n[mvp]\nServer = {}\n",
        url
    );
    if vfs::write_string("/etc/pacman.conf", &config).is_err() {
        return false;
    }
    let mut state = state();
    state.base_url = url.to_string();
    state.synced = false;
    true
}

/// Initialize package manager state from the filesystem configuration.
pub fn init() {
    let base = repo_base_url();
    let mut state = state();
    state.base_url = base;
    serial_println!("PACMAN: server {}", state.base_url);
}

pub fn synced() -> bool {
    state().synced
}

/// Download and parse `repo.toml`. Returns the number of packages.
pub fn sync() -> Result<usize, Error> {
    let base = repo_base_url();
    let url = format!("{}/repo.toml", base);
    serial_println!("PACMAN: syncing {}", url);
    let response = net::http_get(&url).map_err(|message| Error::Network(message.to_string()))?;
    if response.status != 200 {
        return Err(Error::Network(format!("HTTP {}", response.status)));
    }
    let text = String::from_utf8_lossy(&response.body);
    serial_println!("PACMAN: repo body {} bytes", response.body.len());
    let packages = match parse_repo(&text) {
        Ok(packages) => packages,
        Err(error) => {
            serial_println!("PACMAN: repo parse error: {}", error);
            return Err(Error::BadArchive(error));
        }
    };
    serial_println!("PACMAN: parsed {} packages", packages.len());
    if packages.is_empty() {
        return Err(Error::BadArchive("repository contains no packages".to_string()));
    }
    let count = packages.len();
    {
        let mut state = state();
        state.packages = packages;
        state.base_url = base;
        state.synced = true;
    }
    let _ = vfs::write_file("/var/lib/pacman/sync/repo.toml", &response.body);
    serial_println!("PACMAN: synchronized {} packages", count);
    Ok(count)
}

fn ensure_synced() -> Result<(), Error> {
    if synced() {
        Ok(())
    } else {
        sync().map(|_| ())
    }
}

pub fn search(query: &str) -> Result<Vec<Package>, Error> {
    ensure_synced()?;
    let query = query.to_ascii_lowercase();
    let state = state();
    Ok(state
        .packages
        .iter()
        .filter(|package| {
            query.is_empty()
                || package.name.to_ascii_lowercase().contains(&query)
                || package
                    .description
                    .to_ascii_lowercase()
                    .contains(&query)
        })
        .cloned()
        .collect())
}

pub fn info(name: &str) -> Result<Package, Error> {
    ensure_synced()?;
    let state = state();
    state
        .packages
        .iter()
        .find(|package| package.name == name)
        .cloned()
        .ok_or(Error::NotFound)
}

fn find_package(name: &str) -> Option<Package> {
    state()
        .packages
        .iter()
        .find(|package| package.name == name)
        .cloned()
}

/// Resolve a package and its dependencies into an install order.
pub fn resolve_order(name: &str) -> Result<Vec<String>, Error> {
    ensure_synced()?;
    let mut order = Vec::new();
    let mut visiting = Vec::new();
    resolve_recursive(name, &mut order, &mut visiting)?;
    Ok(order)
}

fn resolve_recursive(
    name: &str,
    order: &mut Vec<String>,
    visiting: &mut Vec<String>,
) -> Result<(), Error> {
    let name = dependency_name(name);
    if order.iter().any(|existing| existing == name) {
        return Ok(());
    }
    if visiting.iter().any(|existing| existing == name) {
        return Ok(());
    }
    let package = find_package(name).ok_or_else(|| Error::MissingDependency(name.to_string()))?;
    visiting.push(name.to_string());
    for dependency in &package.depends {
        resolve_recursive(dependency, order, visiting)?;
    }
    visiting.pop();
    order.push(name.to_string());
    Ok(())
}

fn dependency_name(spec: &str) -> &str {
    let end = spec
        .find(|ch: char| ch == '<' || ch == '>' || ch == '=' || ch == ':')
        .unwrap_or(spec.len());
    spec[..end].trim()
}

/// Install a package and all dependencies.
pub fn install(name: &str) -> Result<(), Error> {
    ensure_synced()?;
    let order = resolve_order(name)?;
    for package in order {
        install_one(&package)?;
    }
    Ok(())
}

fn install_one(name: &str) -> Result<(), Error> {
    {
        if state().installed.contains_key(name) {
            return Ok(());
        }
    }
    let package = find_package(name).ok_or(Error::NotFound)?;
    let base = state().base_url.clone();
    let url = if package.url.starts_with("http://") {
        package.url.clone()
    } else {
        format!("{}/{}", base.trim_end_matches('/'), package.url.trim_start_matches('/'))
    };
    serial_println!("PACMAN: downloading {} from {}", package.name, url);
    let response = net::http_get(&url).map_err(|message| Error::Network(message.to_string()))?;
    if response.status != 200 {
        return Err(Error::Network(format!("HTTP {}", response.status)));
    }
    let actual = sha256_hex(&response.body);
    if !package.sha256.is_empty()
        && !actual.eq_ignore_ascii_case(package.sha256.trim())
    {
        serial_println!(
            "PACMAN: checksum mismatch {} expected {} got {}",
            package.name,
            package.sha256,
            actual
        );
        return Err(Error::Checksum(package.name.clone()));
    }

    let archive = TarArchiveRef::new(&response.body)
        .map_err(|_| Error::BadArchive(package.name.clone()))?;
    let mut files = Vec::new();
    for entry in archive.entries() {
        let filename = entry.filename();
        let Ok(raw_name) = filename.as_str() else {
            continue;
        };
        let name = raw_name.trim_start_matches("./").trim_start_matches('/');
        if name.is_empty() || name.split('/').any(|part| part == "..") {
            continue;
        }
        let path = format!("/{}", name);
        vfs::write_file(&path, entry.data())
            .map_err(|error| Error::BadArchive(error.message().to_string()))?;
        files.push(path);
    }
    if files.is_empty() {
        return Err(Error::BadArchive(package.name.clone()));
    }

    record_install(&package, &files);
    if package.name == "firefox" {
        configure_firefox();
    }
    Ok(())
}

/// Make Firefox the default HTML/HTTP handler after a successful install.
fn configure_firefox() {
    let environment = "BROWSER=/usr/bin/firefox\n";
    let mimeapps = "[Default Applications]\n\
text/html=firefox.desktop\n\
application/xhtml+xml=firefox.desktop\n\
x-scheme-handler/http=firefox.desktop\n\
x-scheme-handler/https=firefox.desktop\n";
    let _ = vfs::write_string("/etc/environment", environment);
    let _ = vfs::write_string("/etc/xdg/mimeapps.list", mimeapps);
    serial_println!("PACMAN: configured firefox as default browser");
}

fn record_install(package: &Package, files: &[String]) {
    {
        let mut state = state();
        state.installed.insert(
            package.name.clone(),
            Installed {
                version: package.version.clone(),
                files: files.to_vec(),
            },
        );
    }
    let db_dir = format!("/var/lib/pacman/local/{}", package.name);
    let _ = vfs::mkdir_p(&db_dir);
    let _ = vfs::write_string(
        &format!("{}/desc", db_dir),
        &format!(
            "%NAME%\n{}\n\n%VERSION%\n{}\n\n%DESC%\n{}\n",
            package.name, package.version, package.description
        ),
    );
    let _ = vfs::write_string(
        &format!("{}/files", db_dir),
        &files.join("\n"),
    );
    serial_println!(
        "PACMAN: installed {} {} ({} files)",
        package.name,
        package.version,
        files.len()
    );
}

pub fn remove(name: &str) -> Result<(), Error> {
    let installed = {
        let state = state();
        state.installed.get(name).cloned()
    };
    let Some(installed) = installed else {
        return Err(Error::NotInstalled);
    };
    if let Some(dependent) = required_by(name) {
        return Err(Error::RequiredBy(dependent.to_string()));
    }
    for file in installed.files.iter().rev() {
        let _ = vfs::remove(file);
    }
    let _ = vfs::remove(&format!("/var/lib/pacman/local/{}", name));
    state().installed.remove(name);
    serial_println!("PACMAN: removed {} {}", name, installed.version);
    Ok(())
}

pub fn installed_files(name: &str) -> Vec<String> {
    state()
        .installed
        .get(name)
        .map(|package| package.files.clone())
        .unwrap_or_default()
}

pub fn installed_packages() -> Vec<(String, String)> {
    let state = state();
    state
        .installed
        .iter()
        .map(|(name, package)| (name.clone(), package.version.clone()))
        .collect()
}

pub fn installed_count() -> usize {
    state().installed.len()
}

pub fn is_installed(name: &str) -> bool {
    state().installed.contains_key(name)
}

pub fn app_installed(app: App) -> bool {
    match app {
        App::Firefox => is_installed("firefox"),
        App::Notes => is_installed("notes"),
    }
}

// ---------------------------------------------------------------------------
// Static catalog helpers used by the GUI
// ---------------------------------------------------------------------------

pub fn find(name: &str) -> Option<usize> {
    SPECS.iter().position(|spec| {
        spec.name.eq_ignore_ascii_case(name)
            || spec
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(name))
    })
}

pub fn installed(index: usize) -> bool {
    SPECS
        .get(index)
        .map(|spec| is_installed(spec.name))
        .unwrap_or(false)
}

pub fn required_by(name: &str) -> Option<&'static str> {
    for spec in SPECS.iter() {
        if !is_installed(spec.name) {
            continue;
        }
        if spec.depends.iter().any(|dependency| *dependency == name) {
            return Some(spec.name);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Repository TOML parser
// ---------------------------------------------------------------------------

/// Parse the small TOML subset emitted by `tools/repo-gen`: top-level
/// `[[packages]]` tables with string, integer and array-of-string values.
fn parse_repo(text: &str) -> Result<Vec<Package>, String> {
    let mut packages = Vec::new();
    let mut current: Option<Package> = None;
    let mut lines = text.lines().enumerate();
    while let Some((line_number, raw_line)) = lines.next() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[packages]]" {
            if let Some(package) = current.take() {
                packages.push(package);
            }
            current = Some(Package::default());
            continue;
        }
        if line.starts_with('[') {
            continue;
        }
        let Some(package) = current.as_mut() else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {}: expected key = value", line_number + 1));
        };
        let key = key.trim();
        let mut value = value.trim().to_string();
        if value.starts_with('[') && !value.contains(']') {
            while let Some((_, next_line)) = lines.next() {
                value.push(' ');
                value.push_str(next_line.trim());
                if value.contains(']') {
                    break;
                }
            }
        }
        let value = value.trim();
        match key {
            "name" => package.name = parse_string(value)?,
            "version" => package.version = parse_string(value)?,
            "description" => package.description = parse_string(value)?,
            "depends" => package.depends = parse_array(value)?,
            "files" => package.files = parse_array(value)?,
            "url" => package.url = parse_string(value)?,
            "sha256" => package.sha256 = parse_string(value)?,
            "size_kb" => package.size_kb = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    if let Some(package) = current {
        packages.push(package);
    }
    packages.retain(|package| !package.name.is_empty() && !package.url.is_empty());
    Ok(packages)
}

fn parse_string(value: &str) -> Result<String, String> {
    let value = value
        .split_once('#')
        .map(|(before, _)| before.trim())
        .unwrap_or(value);
    if value.len() < 2 || !value.starts_with('"') || !value.ends_with('"') {
        return Err(format!("expected quoted string, got {}", value));
    }
    Ok(value[1..value.len() - 1].replace("\\\"", "\""))
}

fn parse_array(value: &str) -> Result<Vec<String>, String> {
    let value = value.trim();
    if !value.starts_with('[') || !value.ends_with(']') {
        return Err(format!("expected array, got {}", value));
    }
    let inner = &value[1..value.len() - 1];
    let mut result = Vec::new();
    for item in inner.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        result.push(parse_string(item)?);
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// SHA-256
// ---------------------------------------------------------------------------

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut output = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest.iter() {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0F) as usize] as char);
    }
    output
}
