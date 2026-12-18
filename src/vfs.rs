//! RAM-backed virtual filesystem.
//!
//! The MVP has no disk driver, so every file lives in a `BTreeMap` tree on the
//! heap. Paths are normalized to absolute POSIX-style strings (`/usr/bin`),
//! relative lookups are resolved against the caller's current directory.
//! Pacman unpacks downloaded `tar` archives into this tree, and the shell and
//! graphical file manager operate on it through the helpers below.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use spin::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotFound,
    NotADirectory,
    IsADirectory,
    AlreadyExists,
    NotEmpty,
    InvalidPath,
    PermissionDenied,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Error::NotFound => "no such file or directory",
            Error::NotADirectory => "not a directory",
            Error::IsADirectory => "is a directory",
            Error::AlreadyExists => "already exists",
            Error::NotEmpty => "directory not empty",
            Error::InvalidPath => "invalid path",
            Error::PermissionDenied => "permission denied",
        }
    }
}

pub enum Node {
    Dir(BTreeMap<String, Node>),
    File(Vec<u8>),
}

pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: usize,
}

/// Permission bits, POSIX style: owner read/write/execute.
pub const MODE_FILE: u16 = 0o644;
pub const MODE_DIR: u16 = 0o755;
pub const MODE_EXEC: u16 = 0o755;
const S_IRUSR: u16 = 0o400;
const S_IWUSR: u16 = 0o200;

/// The signed-in account. Root bypasses the permission bits.
const UID_ROOT: u8 = 0;
const UID_USER: u8 = 1;
static UID: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(UID_USER);

pub fn uid() -> u8 {
    UID.load(core::sync::atomic::Ordering::Relaxed)
}

/// Switch the current account; root skips the mode checks.
pub fn set_uid(value: u8) -> bool {
    if value != UID_ROOT && value != UID_USER {
        return false;
    }
    UID.store(value, core::sync::atomic::Ordering::Relaxed);
    true
}

pub fn uid_root() -> u8 {
    UID_ROOT
}

pub fn uid_user() -> u8 {
    UID_USER
}

pub fn user_name(value: u8) -> &'static str {
    if value == UID_ROOT {
        "root"
    } else {
        "user"
    }
}

/// True when the current account may read a node with these bits.
fn may_read(mode: u16) -> bool {
    uid() == UID_ROOT || mode & S_IRUSR != 0
}

/// True when the current account may write a node with these bits.
fn may_write(mode: u16) -> bool {
    uid() == UID_ROOT || mode & S_IWUSR != 0
}

struct Vfs {
    root: Node,
    /// Absolute path -> permission bits. Missing entries fall back to
    /// [`MODE_FILE`] / [`MODE_DIR`].
    modes: BTreeMap<String, u16>,
}

static VFS: Mutex<Option<Vfs>> = Mutex::new(None);

fn empty_dir() -> Node {
    Node::Dir(BTreeMap::new())
}

impl Vfs {
    fn new() -> Self {
        let mut vfs = Vfs {
            root: empty_dir(),
            modes: BTreeMap::new(),
        };
        for path in [
            "/etc",
            "/etc/profile.d",
            "/etc/xdg",
            "/usr",
            "/usr/bin",
            "/usr/lib",
            "/usr/share",
            "/usr/share/applications",
            "/usr/share/firefox",
            "/var",
            "/var/lib",
            "/var/lib/pacman",
            "/var/lib/pacman/local",
            "/var/lib/pacman/sync",
            "/tmp",
            "/home",
            "/home/user",
            "/root",
            "/opt",
        ] {
            let _ = vfs.mkdir_p(path);
        }
        let _ = vfs.write_file(
            "/etc/hostname",
            b"mvp-rust-os\n",
        );
        let _ = vfs.write_file(
            "/etc/os-release",
            b"NAME=\"MVP Rust OS\"\nID=mvp\nVERSION=\"0.3\"\n",
        );
        let _ = vfs.write_file(
            "/etc/pacman.conf",
            b"[options]\nArchitecture = x86_64\n\n[mvp]\nServer = http://10.0.2.2:8000\n",
        );
        let _ = vfs.write_file(
            "/etc/profile",
            b"export PATH=/usr/bin:/bin\n",
        );
        let _ = vfs.write_file(
            "/home/user/readme.txt",
            b"Welcome to MVP Rust OS.\n\nTry:\n  ls /usr/bin\n  pacman -Sy\n  pacman -S firefox\n  firefox /home/user/gallery.html\n  save\n  fm\n",
        );
        let _ = vfs.write_file(
            "/home/user/index.html",
            b"<html><head><title>MVP Rust OS</title>\
<link rel=\"stylesheet\" href=\"style.css\"></head><body>\
<h1>MVP Rust OS</h1><p>This page is stored in the RAM filesystem.</p>\
<p>Its colours come from <b>style.css</b> next to this file.</p>\
<p>Open it with <b>firefox /home/user/index.html</b>.</p>\
<p>Back to the <a href=\"gallery.html\">layout gallery</a>.</p></body></html>",
        );
        let _ = vfs.write_file(
            "/home/user/style.css",
            b"body { background: #f4f7fb; color: #22303f; }\n\
h1 { color: #1a4d8f; font-size: 26px; }\n\
p { color: #3a4a5c; }\n\
b { color: #a8442a; }\n",
        );
        // A real bitmap for the browser: a 32x32 gradient PPM. PPM keeps the
        // decoder tiny compared with PNG or JPEG.
        let mut logo = Vec::new();
        logo.extend_from_slice(b"P6\n96 64\n255\n");
        for y in 0..64usize {
            for x in 0..96usize {
                logo.push((20 + x * 2) as u8);
                logo.push((60 + y * 3) as u8);
                logo.push((90 + x + y) as u8);
            }
        }
        let _ = vfs.write_file("/usr/share/firefox/logo.ppm", &logo);
        // A real PNG (24x18) for the decoder demo, compiled in as bytes.
        let _ = vfs.write_file("/usr/share/firefox/logo.png", include_bytes!("../assets/logo.png"));
        let _ = vfs.write_file(
            "/usr/share/firefox/png.html",
            b"<html><head><title>png test</title>\
<link rel=\"stylesheet\" href=\"/home/user/gallery.css\"></head><body>\
<h1>png test</h1>\
<p class=\"note\">rgb, rgba and palette pngs, all decoded in place.</p>\
<img src=\"logo.png\" alt=\"rgb png\">\
<img src=\"logo_rgba.png\" alt=\"rgba png\">\
<img src=\"logo_pal.png\" alt=\"palette png\">\
</body></html>",
        );
        let _ = vfs.write_file(
            "/usr/share/firefox/logo_rgba.png",
            include_bytes!("../assets/logo_rgba.png"),
        );
        let _ = vfs.write_file(
            "/usr/share/firefox/logo_pal.png",
            include_bytes!("../assets/logo_pal.png"),
        );
        let _ = vfs.write_file(
            "/home/user/gallery.html",
            b"<html><head><title>layout gallery</title>\
<link rel=\"stylesheet\" href=\"gallery.css\"></head><body>\
<h1>layout gallery</h1>\
<p class=\"note\">a real ppm image, a table and css boxes.</p>\
<img src=\"/usr/share/firefox/logo.ppm\" alt=\"rust os logo\">\
<table>\
<tr><td>package</td><td>version</td><td>size</td></tr>\
<tr><td>firefox</td><td>128.0-1</td><td>44000 kb</td></tr>\
<tr><td>notes</td><td>1.0-1</td><td>1024 kb</td></tr>\
</table>\
<div class=\"card\">bordered box with padding around this text.</div>\
<p>see also <a href=\"index.html\">the readme page</a> and\
<a href=\"/home/user/readme.txt\">readme.txt</a>.</p>\
</body></html>",
        );
        let _ = vfs.write_file(
            "/usr/share/firefox/form.html",
            b"<html><head><title>form test</title></head><body>\
<h1>contact form</h1>\
<p>type a name and a message, then press send.</p>\
<form action=\"/usr/share/firefox/thanks.html\">\
<p><input name=\"name\" placeholder=\"your name\"></p>\
<p><input name=\"msg\" placeholder=\"a short message\"></p>\
<p><textarea name=\"note\">hello from the textarea</textarea></p>\
<p><input type=\"checkbox\" name=\"news\" value=\"yes\" checked> send me news</p>\
<p><input type=\"submit\" value=\"send\"></p>\
</form>\
</body></html>",
        );
        let _ = vfs.write_file(
            "/usr/share/firefox/thanks.html",
            b"<html><head><title>sent</title></head><body>\
<h1>thanks</h1>\
<p>the form was submitted from the browser.</p>\
</body></html>",
        );
        let _ = vfs.write_file(
            "/home/user/gallery.css",
            b"body { background: #ffffff; color: #22303f; }\n\
h1 { color: #1a4d8f; }\n\
.note { color: #5a6a7c; margin-top: 10px; }\n\
.card { background: #eef4ff; border: 2px solid #1a4d8f; padding: 12px; color: #22303f; }\n\
table { margin-top: 12px; }\n",
        );
        vfs
    }

    fn readable(&self, path: &str) -> bool {
        may_read(self.mode_of(path))
    }

    fn writable(&self, path: &str) -> bool {
        may_write(self.mode_of(path))
    }

    /// Permission bits for a path; defaults depend on the node kind.
    fn mode_of(&self, path: &str) -> u16 {
        if let Some(mode) = self.modes.get(path) {
            return *mode;
        }
        match self.node(path) {
            Some(Node::Dir(_)) => MODE_DIR,
            Some(Node::File(_)) => MODE_FILE,
            None => {
                // A path that does not exist yet inherits the parent's kind.
                if path.ends_with('/') {
                    MODE_DIR
                } else {
                    MODE_FILE
                }
            }
        }
    }

    fn set_mode(&mut self, path: &str, mode: u16) {
        let key = if path.is_empty() { "/" } else { path };
        self.modes.insert(key.to_string(), mode);
    }

    fn forget_mode(&mut self, path: &str) {
        let prefix = path.trim_end_matches('/').to_string();
        let mut drop = Vec::new();
        for key in self.modes.keys() {
            if key == &prefix || key.starts_with(&(prefix.clone() + "/")) {
                drop.push(key.clone());
            }
        }
        for key in drop {
            self.modes.remove(&key);
        }
    }

    fn node(&self, path: &str) -> Option<&Node> {
        let mut node = &self.root;
        for component in components(path) {
            match node {
                Node::Dir(children) => node = children.get(component)?,
                Node::File(_) => return None,
            }
        }
        Some(node)
    }

    fn node_mut(&mut self, path: &str) -> Option<&mut Node> {
        let mut node = &mut self.root;
        for component in components(path) {
            match node {
                Node::Dir(children) => node = children.get_mut(component)?,
                Node::File(_) => return None,
            }
        }
        Some(node)
    }

    fn parent_mut(&mut self, path: &str) -> Result<(&mut Node, String), Error> {
        let (parent, name) = split_parent(path).ok_or(Error::InvalidPath)?;
        let node = self.node_mut(parent).ok_or(Error::NotFound)?;
        match node {
            Node::Dir(_) => Ok((node, name.to_string())),
            Node::File(_) => Err(Error::NotADirectory),
        }
    }

    fn mkdir_p(&mut self, path: &str) -> Result<(), Error> {
        let mut node = &mut self.root;
        for component in components(path) {
            let directory = match node {
                Node::Dir(children) => children,
                Node::File(_) => return Err(Error::NotADirectory),
            };
            node = directory
                .entry(component.to_string())
                .or_insert_with(empty_dir);
            if matches!(node, Node::File(_)) {
                return Err(Error::AlreadyExists);
            }
        }
        // Record the mode for the directory and every missing parent.
        let mut built = String::new();
        for component in components(path) {
            built.push('/');
            built.push_str(component);
            if !self.modes.contains_key(&built) {
                self.modes.insert(built.clone(), MODE_DIR);
            }
        }
        Ok(())
    }

    /// Insert or replace a file, ignoring permission bits. Used by snapshot
    /// restore, where the stored modes must not block their own contents.
    fn put_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let parent = {
            let (parent, _name) = split_parent(path).ok_or(Error::InvalidPath)?;
            parent.to_string()
        };
        self.mkdir_p(&parent)?;
        let (node, name) = self.parent_mut(path)?;
        if let Node::Dir(children) = node {
            if matches!(children.get(&name), Some(Node::Dir(_))) {
                return Err(Error::IsADirectory);
            }
            children.insert(name, Node::File(data.to_vec()));
            if !self.modes.contains_key(path) {
                self.modes.insert(path.to_string(), MODE_FILE);
            }
            Ok(())
        } else {
            Err(Error::NotADirectory)
        }
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let parent = {
            let (parent, _name) = split_parent(path).ok_or(Error::InvalidPath)?;
            parent.to_string()
        };
        if self.node(&parent).is_some() && !self.writable(&parent) {
            crate::serial_println!("VFS: denied write {}", path);
            return Err(Error::PermissionDenied);
        }
        self.mkdir_p(&parent)?;
        // An existing file must be writable; new files default to 0644.
        if self.node(path).is_some() && !self.writable(path) {
            crate::serial_println!("VFS: denied write {}", path);
            return Err(Error::PermissionDenied);
        }
        self.put_file(path, data)
    }

    /// Move a node out of its parent, returning it.
    fn detach(&mut self, path: &str) -> Result<Node, Error> {
        let (parent, name) = split_parent(path).ok_or(Error::InvalidPath)?;
        let parent_node = self.node_mut(parent).ok_or(Error::NotFound)?;
        let Node::Dir(children) = parent_node else {
            return Err(Error::NotADirectory);
        };
        children.remove(name).ok_or(Error::NotFound)
    }

    /// Link a detached node under `path`. The parent must already exist.
    fn attach(&mut self, path: &str, node: Node) -> Result<(), Error> {
        let (parent_node, name) = self.parent_mut(path)?;
        let Node::Dir(children) = parent_node else {
            return Err(Error::NotADirectory);
        };
        if children.contains_key(&name) {
            return Err(Error::AlreadyExists);
        }
        children.insert(name, node);
        Ok(())
    }

    fn clone_node(node: &Node) -> Node {
        match node {
            Node::Dir(children) => {
                let mut copy = BTreeMap::new();
                for (name, child) in children {
                    copy.insert(name.clone(), Self::clone_node(child));
                }
                Node::Dir(copy)
            }
            Node::File(data) => Node::File(data.clone()),
        }
    }

    /// Move the recorded mode entries of a subtree from one prefix to another.
    fn remap_modes(&mut self, from: &str, to: &str) {
        let from = from.trim_end_matches('/');
        let to = to.trim_end_matches('/');
        let prefix = format!("{}/", from);
        let mut moves: Vec<(String, String, u16)> = Vec::new();
        for (key, mode) in self.modes.iter() {
            if key == from {
                moves.push((key.clone(), to.to_string(), *mode));
            } else if key.starts_with(&prefix) {
                let suffix = &key[prefix.len()..];
                moves.push((key.clone(), format!("{}/{}", to, suffix), *mode));
            }
        }
        for (old, _, _) in &moves {
            self.modes.remove(old);
        }
        for (_, new, mode) in moves {
            self.modes.insert(new, mode);
        }
    }

    /// Copy the recorded mode entries of a subtree to a new prefix.
    fn copy_modes(&mut self, from: &str, to: &str) {
        let from = from.trim_end_matches('/');
        let to = to.trim_end_matches('/');
        let prefix = format!("{}/", from);
        let mut copies: Vec<(String, u16)> = Vec::new();
        if let Some(mode) = self.modes.get(from) {
            copies.push((to.to_string(), *mode));
        }
        for (key, mode) in self.modes.iter() {
            if key.starts_with(&prefix) {
                let suffix = &key[prefix.len()..];
                copies.push((format!("{}/{}", to, suffix), *mode));
            }
        }
        for (path, mode) in copies {
            self.modes.insert(path, mode);
        }
    }

    fn remove_tree(&mut self, path: &str) -> Result<(), Error> {
        let (parent, _name) = split_parent(path).ok_or(Error::InvalidPath)?;
        if !self.writable(parent) {
            crate::serial_println!("VFS: denied remove {}", path);
            return Err(Error::PermissionDenied);
        }
        self.detach(path)?;
        self.forget_mode(path);
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<(), Error> {
        let parent = {
            let (parent, _name) = split_parent(path).ok_or(Error::InvalidPath)?;
            parent.to_string()
        };
        if !self.writable(&parent) {
            crate::serial_println!("VFS: denied remove {}", path);
            return Err(Error::PermissionDenied);
        }
        let (node, name) = self.parent_mut(path)?;
        if let Node::Dir(children) = node {
            match children.get(&name) {
                Some(Node::Dir(entries)) if !entries.is_empty() => Err(Error::NotEmpty),
                Some(_) => {
                    children.remove(&name);
                    self.forget_mode(path);
                    Ok(())
                }
                None => Err(Error::NotFound),
            }
        } else {
            Err(Error::NotADirectory)
        }
    }
}

fn components(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|part| !part.is_empty() && *part != ".")
}

fn split_parent(path: &str) -> Option<(&str, &str)> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some(("/", &trimmed[1..])),
        Some(index) => Some((&trimmed[..index], &trimmed[index + 1..])),
        None => None,
    }
}

/// Initialize the filesystem with the base directory layout and config files.
pub fn init() {
    *VFS.lock() = Some(Vfs::new());
}

/// Resolve `path` against `cwd` and return a normalized absolute path.
pub fn normalize(cwd: &str, path: &str) -> String {
    if path.is_empty() {
        return normalize("/", cwd);
    }
    let full = if path.starts_with('/') {
        path.to_string()
    } else {
        let mut joined = String::from(cwd);
        if !joined.ends_with('/') {
            joined.push('/');
        }
        joined.push_str(path);
        joined
    };

    let mut parts: Vec<&str> = Vec::new();
    for part in full.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut result = String::new();
    for part in parts {
        result.push('/');
        result.push_str(part);
    }
    if result.is_empty() {
        result.push('/');
    }
    result
}

pub fn exists(path: &str) -> bool {
    with(|vfs| vfs.node(path).is_some())
}

pub fn is_dir(path: &str) -> bool {
    with(|vfs| matches!(vfs.node(path), Some(Node::Dir(_))))
}

pub fn is_file(path: &str) -> bool {
    with(|vfs| matches!(vfs.node(path), Some(Node::File(_))))
}

pub fn read_file(path: &str) -> Result<Vec<u8>, Error> {
    with(|vfs| match vfs.node(path) {
        Some(Node::File(data)) => {
            if !vfs.readable(path) {
                crate::serial_println!("VFS: denied read {}", path);
                return Err(Error::PermissionDenied);
            }
            Ok(data.clone())
        }
        Some(Node::Dir(_)) => Err(Error::IsADirectory),
        None => Err(Error::NotFound),
    })
}

/// Permission bits for a path (octal, e.g. `0o644`).
pub fn mode(path: &str) -> Option<u16> {
    with(|vfs| vfs.node(path).map(|_| vfs.mode_of(path)))
}

/// Change permission bits. Only the low nine bits are stored.
pub fn set_mode(path: &str, mode: u16) -> Result<(), Error> {
    let mode = mode & 0o777;
    let result = with(|vfs| {
        if vfs.node(path).is_none() {
            return Err(Error::NotFound);
        }
        vfs.set_mode(path, mode);
        Ok(())
    });
    if result.is_ok() {
        crate::serial_println!("VFS: chmod {} {:o}", path, mode);
        crate::disk::mark_dirty();
    }
    result
}

/// Render a mode as `-rw-r--r--` (or `drwxr-xr-x` for directories).
pub fn mode_string(path: &str) -> String {
    let mode = mode(path).unwrap_or(MODE_FILE);
    let is_dir = is_dir(path);
    let mut text = String::with_capacity(10);
    text.push(if is_dir { 'd' } else { '-' });
    for shift in [6u16, 3, 0] {
        let bits = (mode >> shift) & 0o7;
        text.push(if bits & 0o4 != 0 { 'r' } else { '-' });
        text.push(if bits & 0o2 != 0 { 'w' } else { '-' });
        text.push(if bits & 0o1 != 0 { 'x' } else { '-' });
    }
    text
}

pub fn read_string(path: &str) -> Result<String, Error> {
    let bytes = read_file(path)?;
    String::from_utf8(bytes).map_err(|_| Error::InvalidPath)
}

pub fn write_file(path: &str, data: &[u8]) -> Result<(), Error> {
    let result = with(|vfs| vfs.write_file(path, data));
    if result.is_ok() {
        crate::disk::mark_dirty();
    }
    result
}

pub fn write_string(path: &str, data: &str) -> Result<(), Error> {
    write_file(path, data.as_bytes())
}

pub fn mkdir_p(path: &str) -> Result<(), Error> {
    let result = with(|vfs| vfs.mkdir_p(path));
    if result.is_ok() {
        crate::disk::mark_dirty();
    }
    result
}

pub fn mkdir(path: &str) -> Result<(), Error> {
    let result = with(|vfs| {
        if vfs.node(path).is_some() {
            return Err(Error::AlreadyExists);
        }
        vfs.mkdir_p(path)
    });
    if result.is_ok() {
        crate::disk::mark_dirty();
    }
    result
}

pub fn remove(path: &str) -> Result<(), Error> {
    if path == "/" {
        return Err(Error::InvalidPath);
    }
    let result = with(|vfs| vfs.remove(path));
    if result.is_ok() {
        crate::disk::mark_dirty();
    }
    result
}

/// Delete a file or a whole directory tree.
pub fn remove_all(path: &str) -> Result<(), Error> {
    if path == "/" {
        return Err(Error::InvalidPath);
    }
    let result = with(|vfs| vfs.remove_tree(path));
    if result.is_ok() {
        crate::serial_println!("VFS: removed tree {}", path);
        crate::disk::mark_dirty();
    }
    result
}

/// Rename or move a file or directory, keeping permission bits.
pub fn rename(from: &str, to: &str) -> Result<(), Error> {
    if from == "/" || to == "/" || from == to {
        return Err(Error::InvalidPath);
    }
    let prefix = format!("{}/", from.trim_end_matches('/'));
    if to.starts_with(&prefix) || from.starts_with(&format!("{}/", to.trim_end_matches('/'))) {
        return Err(Error::InvalidPath);
    }
    let result = with(|vfs| {
        if vfs.node(from).is_none() {
            return Err(Error::NotFound);
        }
        if vfs.node(to).is_some() {
            return Err(Error::AlreadyExists);
        }
        // Both parents must be writable; the destination parent may be new.
        {
            let (parent, _) = split_parent(from).ok_or(Error::InvalidPath)?;
            if vfs.node(parent).is_some() && !vfs.writable(parent) {
                return Err(Error::PermissionDenied);
            }
        }
        let (to_parent, _) = split_parent(to).ok_or(Error::InvalidPath)?;
        if vfs.node(to_parent).is_some() && !vfs.writable(to_parent) {
            return Err(Error::PermissionDenied);
        }
        vfs.mkdir_p(to_parent)?;
        let node = vfs.detach(from)?;
        vfs.attach(to, node)?;
        vfs.remap_modes(from, to);
        Ok(())
    });
    if result.is_ok() {
        crate::serial_println!("VFS: renamed {} -> {}", from, to);
        crate::disk::mark_dirty();
    }
    result
}

/// Copy a file or a directory tree; modes are copied for every entry.
pub fn copy(from: &str, to: &str) -> Result<(), Error> {
    if from == "/" || to == "/" || from == to {
        return Err(Error::InvalidPath);
    }
    if to.starts_with(&format!("{}/", from.trim_end_matches('/'))) {
        return Err(Error::InvalidPath);
    }
    let result = with(|vfs| {
        let clone = {
            let Some(node) = vfs.node(from) else {
                return Err(Error::NotFound);
            };
            if matches!(node, Node::File(_)) && !vfs.readable(from) {
                return Err(Error::PermissionDenied);
            }
            Vfs::clone_node(node)
        };
        if vfs.node(to).is_some() {
            return Err(Error::AlreadyExists);
        }
        let (parent, _) = split_parent(to).ok_or(Error::InvalidPath)?;
        vfs.mkdir_p(parent)?;
        if !vfs.writable(parent) {
            return Err(Error::PermissionDenied);
        }
        vfs.attach(to, clone)?;
        vfs.copy_modes(from, to);
        Ok(())
    });
    if result.is_ok() {
        crate::serial_println!("VFS: copied {} -> {}", from, to);
        crate::disk::mark_dirty();
    }
    result
}

pub fn list(path: &str) -> Result<Vec<Entry>, Error> {
    with(|vfs| match vfs.node(path) {
        Some(Node::Dir(children)) => {
            let mut entries = Vec::with_capacity(children.len());
            for (name, node) in children {
                entries.push(Entry {
                    name: name.clone(),
                    is_dir: matches!(node, Node::Dir(_)),
                    size: match node {
                        Node::File(data) => data.len(),
                        Node::Dir(_) => 0,
                    },
                });
            }
            Ok(entries)
        }
        Some(Node::File(_)) => Err(Error::NotADirectory),
        None => Err(Error::NotFound),
    })
}

pub fn file_len(path: &str) -> Option<usize> {
    with(|vfs| match vfs.node(path) {
        Some(Node::File(data)) => Some(data.len()),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Disk image support
// ---------------------------------------------------------------------------

/// Serialize every directory and file, in tree order.
///
/// Entry layout (little endian): tag u8 (1 = directory, 2 = file), path length
/// u16, path bytes, and for files a length u32 followed by the contents. The
/// stream is terminated by a zero tag.
pub fn snapshot(out: &mut Vec<u8>) {
    with(|vfs| vfs.snapshot_dir("", &vfs.root, out));
    out.push(0);
}

/// Replace the filesystem with a snapshot. Returns false on malformed data.
///
/// `with_mode` selects the v2 layout, which stores a mode word after the tag;
/// v1 snapshots (written by older builds) are read without it.
pub fn restore(data: &[u8], with_mode: bool) -> bool {
    let mut vfs = Vfs {
        root: empty_dir(),
        modes: BTreeMap::new(),
    };
    let mut index = 0usize;
    let mut entries = 0usize;
    while index < data.len() {
        let tag = data[index];
        index += 1;
        if tag == 0 {
            break;
        }
        let mut mode = 0u16;
        if with_mode {
            if index + 2 > data.len() {
                return false;
            }
            mode = u16::from_le_bytes([data[index], data[index + 1]]);
            index += 2;
        }
        if index + 2 > data.len() {
            return false;
        }
        let length = u16::from_le_bytes([data[index], data[index + 1]]) as usize;
        index += 2;
        if index + length > data.len() {
            return false;
        }
        let Ok(path) = core::str::from_utf8(&data[index..index + length]) else {
            return false;
        };
        index += length;
        match tag {
            1 => {
                if vfs.mkdir_p(path).is_err() {
                    return false;
                }
                if with_mode {
                    vfs.set_mode(path, mode & 0o777);
                }
            }
            2 => {
                if index + 4 > data.len() {
                    return false;
                }
                let size = u32::from_le_bytes([
                    data[index],
                    data[index + 1],
                    data[index + 2],
                    data[index + 3],
                ]) as usize;
                index += 4;
                if index + size > data.len() {
                    return false;
                }
                if vfs.put_file(path, &data[index..index + size]).is_err() {
                    return false;
                }
                if with_mode {
                    vfs.set_mode(path, mode & 0o777);
                }
                index += size;
            }
            _ => return false,
        }
        entries += 1;
    }
    if entries == 0 {
        return false;
    }
    *VFS.lock() = Some(vfs);
    true
}

fn push_path(out: &mut Vec<u8>, path: &str) {
    let bytes = path.as_bytes();
    let length = bytes.len().min(u16::MAX as usize);
    out.extend_from_slice(&(length as u16).to_le_bytes());
    out.extend_from_slice(&bytes[..length]);
}

impl Vfs {
    fn snapshot_dir(&self, path: &str, node: &Node, out: &mut Vec<u8>) {
        let Node::Dir(children) = node else {
            return;
        };
        if !path.is_empty() {
            out.push(1);
            let mode = self.mode_of(path);
            out.extend_from_slice(&mode.to_le_bytes());
            push_path(out, path);
        }
        for (name, child) in children {
            let mut child_path = String::from(path);
            child_path.push('/');
            child_path.push_str(name);
            match child {
                Node::Dir(_) => self.snapshot_dir(&child_path, child, out),
                Node::File(data) => {
                    out.push(2);
                    let mode = self.mode_of(&child_path);
                    out.extend_from_slice(&mode.to_le_bytes());
                    push_path(out, &child_path);
                    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                    out.extend_from_slice(data);
                }
            }
        }
    }
}

fn with<R>(f: impl FnOnce(&mut Vfs) -> R) -> R {
    let mut guard = VFS.lock();
    let vfs = guard.as_mut().expect("VFS used before init");
    f(vfs)
}
