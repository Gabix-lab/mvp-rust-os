//! Generate the MVP pacman repository.
//!
//! Produces `repo.toml` plus one uncompressed ustar archive per package. The
//! kernel downloads both over HTTP, verifies each archive's SHA-256 checksum
//! and unpacks it into the RAM VFS. Using serde + toml here keeps the index
//! format honest; the kernel has a tiny parser for the same subset.

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
struct Repo {
    repo: String,
    packages: Vec<Entry>,
}

#[derive(Serialize)]
struct Entry {
    name: String,
    version: String,
    description: String,
    size_kb: u64,
    url: String,
    sha256: String,
    depends: Vec<String>,
    files: Vec<String>,
}

struct PackageFile {
    path: &'static str,
    data: Vec<u8>,
    mode: u32,
}

struct PackageSpec {
    name: &'static str,
    version: &'static str,
    description: &'static str,
    depends: &'static [&'static str],
    files: Vec<PackageFile>,
}

fn text(path: &'static str, text: &str) -> PackageFile {
    PackageFile {
        path,
        data: text.as_bytes().to_vec(),
        mode: 0o644,
    }
}

fn executable(path: &'static str, text: &str) -> PackageFile {
    PackageFile {
        path,
        data: text.as_bytes().to_vec(),
        mode: 0o755,
    }
}

fn firefox_start_page() -> String {
    String::from(
        "<html><head><title>new tab</title>\
<link rel=\"stylesheet\" href=\"/home/user/gallery.css\"></head><body>\
<h1>MVP Firefox</h1>\
<p class=\"note\">a small browser with images, css and accents.</p>\
<p>magyar proba: \u{00E1}\u{00E9}\u{00ED}\u{00F3}\u{00F6}\u{0151}\u{00FA}\u{00FC}\u{0171} \
\u{00C1}\u{00C9}\u{00CD}\u{00D3}\u{00D6}\u{0150}\u{00DA}\u{00DC}\u{0170}</p>\
<img src=\"/usr/share/firefox/logo.ppm\" alt=\"rust os logo\">\
<form action=\"https://duckduckgo.com/html/\">\
<p><input name=\"q\" placeholder=\"search the web\"></p>\
<p><input type=\"submit\" value=\"search\"></p>\
</form>\
<p>or open <a href=\"/home/user/gallery.html\">the layout gallery</a>.</p>\
</body></html>",
    )
}

fn packages() -> Vec<PackageSpec> {
    vec![
        PackageSpec {
            name: "netbase",
            version: "1.0-1",
            description: "Network configuration and support files",
            depends: &[],
            files: vec![
                text("usr/lib/libnet.so", "mvp-rust-os netbase 1.0\n"),
                text("etc/net.conf", "nameserver 10.0.2.3\ngateway 10.0.2.2\n"),
            ],
        },
        PackageSpec {
            name: "firefox",
            version: "128.0-1",
            description: "Default web browser with HTML/HTTP rendering",
            depends: &["netbase"],
            files: vec![
                executable(
                    "usr/bin/firefox",
                    "#!/bin/sh\n# MVP Rust OS Firefox launcher marker.\n# The kernel native browser implements this command.\nexport BROWSER=/usr/bin/firefox\nexec firefox \"$@\"\n",
                ),
                text("usr/share/firefox/start.html", &firefox_start_page()),
                text(
                    "usr/share/applications/firefox.desktop",
                    "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/usr/bin/firefox %u\nMimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;\nCategories=Network;WebBrowser;\n",
                ),
                text(
                    "etc/profile.d/browser.sh",
                    "export BROWSER=/usr/bin/firefox\n",
                ),
                text(
                    "etc/xdg/mimeapps.list",
                    "[Default Applications]\ntext/html=firefox.desktop\napplication/xhtml+xml=firefox.desktop\nx-scheme-handler/http=firefox.desktop\nx-scheme-handler/https=firefox.desktop\n",
                ),
            ],
        },
    ]
}

fn make_archive(files: &[PackageFile]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for file in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(file.data.len() as u64);
        header.set_mode(file.mode);
        header.set_mtime(0);
        header.set_cksum();
        builder
            .append_data(&mut header, file.path, Cursor::new(&file.data))
            .expect("write tar entry");
    }
    builder.finish().expect("finish tar");
    builder.into_inner().expect("tar bytes")
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push_str(&format!("{:02x}", byte));
    }
    output
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("repo"));
    fs::create_dir_all(&out).expect("create repo directory");

    let mut entries = Vec::new();
    for package in packages() {
        let archive = make_archive(&package.files);
        let filename = format!("{}-{}.pkg.tar", package.name, package.version);
        fs::write(out.join(&filename), &archive).expect("write package");
        entries.push(Entry {
            name: package.name.to_string(),
            version: package.version.to_string(),
            description: package.description.to_string(),
            size_kb: ((archive.len() as u64) + 1023) / 1024,
            url: filename,
            sha256: sha256_hex(&archive),
            depends: package.depends.iter().map(|dep| dep.to_string()).collect(),
            files: package
                .files
                .iter()
                .map(|file| format!("/{}", file.path))
                .collect(),
        });
    }

    let repo = Repo {
        repo: "mvp".to_string(),
        packages: entries,
    };
    let index = toml::to_string_pretty(&repo).expect("serialize repo.toml");
    fs::write(out.join("repo.toml"), &index).expect("write repo.toml");

    let mut html = String::from(
        "<html><head><title>MVP Rust OS repository</title></head><body><h1>MVP repository</h1><ul>",
    );
    for package in &repo.packages {
        html.push_str(&format!(
            "<li><a href=\"/{}\">{}</a> {}</li>",
            package.url, package.name, package.version
        ));
    }
    html.push_str("</ul><p><a href=\"/repo.toml\">repo.toml</a></p></body></html>");
    fs::write(out.join("index.html"), html).expect("write index.html");

    println!("repository written to {}", out.display());
    println!("repo.toml lists {} packages", repo.packages.len());
}
