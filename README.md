# MVP Rust OS

A small Windows-7-looking desktop that runs on bare metal (x86_64, no OS
underneath), written in Rust with `no_std`. It boots from a BIOS disk image
built with [`bootloader`](https://github.com/rust-osdev/bootloader), draws
directly into the framebuffer and is driven by PS/2 keyboard and mouse
interrupts.

Everything lives in RAM: the filesystem, downloaded packages and open windows.
An optional virtio-blk disk keeps the filesystem between boots (`save`).

## Features

![The browser form demo: real outline text, input fields, a tick box and a send button](artifacts/form.png "width=760")

**Desktop**
- Gradient wallpaper, flat title bars and taskbar, rounded window frames,
  start menu, power menu.
- Draggable, resizable windows with minimise / maximise / close, z-order focus.
  The focused window wears an accent frame.
- Alt+Tab opens a task switcher (Alt+Shift+Tab walks back, Alt commits, Esc
  cancels); a minimized window is restored when it is picked. Alt+F4 closes the
  focused window. Drag a window to a screen edge for a snap preview, double
  click the title bar to maximise or restore, and windows stop at a minimum
  size instead of collapsing.
- Right-click menus: a title bar offers restore/maximise, minimise and close
  (Alt+Space does the same for the focused window), and the file list offers
  open, copy, cut, rename, delete, new folder, paste and refresh on a row, or
  new folder, paste and refresh on the empty background. Arrow keys walk the
  menu, Enter runs the entry, Esc or a click elsewhere closes it.
- Flicker-free painting: damage rectangles plus a save-under software cursor.
- Bitmap 5x7 font with Hungarian accented glyphs for the desktop chrome, plus a
  bundled TrueType engine (DejaVu Sans regular/bold/mono) for web pages.
  `keyb hu` selects the
  standard 102-key Hungarian layout: `0` left of the `1`, `ö ü ó` on the
  number row, `é á` at the end of the home row, `í` on the ISO key, and
  AltGr for `[ ] { } @ # & * $ < > | \ ~ ^`.
- Lowercase UI labels, Windows 7 palette.
- Mouse wheel scrolls the window under the pointer without changing focus or
  z-order: three lines per notch in the terminal, editor and browser, two rows
  in the file manager. Toolbars, title bars and the status line ignore it.
  Both pointer paths work: the VMware absolute pointer (fourth data word) and
  the PS/2 IntelliMouse protocol (four-byte packets).

**Terminal**
- ~80 commands: `ls`, `cd`, `type`, `mkdir`, `del -r`, `mv`, `cp`, `stat`,
  `chmod`, `tree`, `df`, `du`, `grep`, `head`, `tail`, `wc`, `history`,
  `apps`, `about`, `uptime`, `ver`, …
- Pipes (`type a.txt | grep rust | head -3`) and output redirection.
- Command chaining with `;` and `&&` (the second runs only after a success).
- Shell variables: `set NAME=value`, `$NAME` expansion, plus built-ins
  `$pwd`, `$home`, `$user`, `$shell`, `$path`.
- Wildcards `*` and `?`, expanded from the working directory.
- History expansion: `!!` repeats the last line, `!3` repeats line 3.
- Scripts: `sh file.sh` or just `file.sh`, one command per line, `#` comments.
- Tab completion, cursor movement with the arrow keys, scrollback.
- Ctrl+Backspace and Ctrl+Delete delete whole words in the input line.
- Ctrl+V pastes the shared clipboard into the input line, so a command
  copied in the editor can be run here.

**Files**
- In-RAM tree (`/`, `/home/user`, `/etc`, `/usr/bin`, `/usr/share/firefox`).
- Unix-style permission bits, `chmod 444` / `chmod u+w` / `chmod u=rw,g=r`.
- Two accounts: `user` (uid 1) and `root` (uid 0, bypasses the mode bits),
  switched with `su`. `whoami`, `users`.
- File manager: list, open, rename (Ctrl+R), copy/cut/paste (Ctrl+C/X/V),
  delete, new folder, and text files open in the editor. Ctrl+click toggles
  rows, Shift+click or Shift+arrows take a range, Ctrl+A takes all, and the
  status line counts them; Delete, copy and cut then act on the whole group.
  Dragging a selection onto a folder row moves it there.
- Text editor: type, arrow keys, Ctrl+S to save, status line with the path.
  Ctrl+F finds (hits highlighted, Enter/Up walks them), Ctrl+Z undoes, and
  drag, double click, Shift+arrows or Ctrl+A select text; Ctrl+C/X act on the
  selection, typing replaces it, and Ctrl+V pastes the shared clipboard.

![Find in the editor: all three hits highlighted, the current one amber](artifacts/editor-find.png "width=760")

**Browser ("Firefox")**
- HTML subset: headings, paragraphs, lists, tables, inline styles, CSS
  stylesheets from `<style>` and `<link>`, colours, borders, margins.
- PNG decoder (RGB, RGBA, palette) with the images laid out in the flow.
- Links, scrolling, and a toolbar with back and forward buttons (Backspace
  also goes back). Ctrl+L focuses the address bar with the URL selected;
  typing a bare word turns into a DuckDuckGo search, a host name into
  `http://host/`, and a path loads from the RAM filesystem.
- Loading runs without freezing the desktop: a small spinner turns in the
  toolbar while the request is in flight, and Esc (or clicking the spinner)
  abandons it. Successes stack up in the back history, so back and forward
  move between pages even after a failed load.
- Page text is real outline text: three DejaVu faces (sans, sans bold, mono)
  are bundled into the image and rasterized with `ab_glyph`, so letters are
  proportional and antialiased at their CSS pixel size. Headings are bold,
  `<b>`/`<strong>` and `font-weight: bold` switch to the bold face, `em` and
  `%` sizes resolve against 16px. The desktop chrome keeps the 5x7 bitmap grid.
- UTF-8 page text comes straight from the font, so Hungarian accents
  (á é í ó ö ő ú ü ű) keep their marks instead of turning into `?`.
- `firefox` with no argument opens the packaged start page: bold heading,
  PNG logo, an accent demo line, a working search box and a gallery link.
- Find in page: Ctrl+F opens a search bar, matches are highlighted, Enter or
  Down jumps to the next hit, Up to the previous, Esc closes.
- History and bookmark panel: Ctrl+D bookmarks the page, Ctrl+B opens the
  dropdown (bookmarks first, then visited pages), a click opens the entry.
- Ctrl+S saves the loaded page next to its source (`*.saved.html`); remote
  pages are saved as readable text.
- Forms: `<input>` (text/password/checkbox/submit), `<textarea>`,
  `<form action>`. Tab and Enter move between controls, GET query on submit.

![Find in page with the matching word highlighted](artifacts/find.png "width=760")

![The start page in the bundled DejaVu font: bold heading, logo image, accented text and a search box](artifacts/browser-start.png "width=760")

![The page view: real text, a table, a bordered css box and links](artifacts/browser.png "width=760")

![The history dropdown: two bookmarks on top, then a visited page](artifacts/extras-panel.png "width=760")

**Networking**
- virtio-net + smoltcp, `ping`, `ifconfig`, HTTP/1.1 GET.
- `pacman -Sy` / `pacman -S firefox` install packages from the local repo
  served over QEMU user networking (`10.0.2.2:8000`).
- HTTPS through a host-side proxy (`scripts/webproxy.py`, port 8080).

**Processes**
- A PID per window, `ps` prints a real table (pid, state, cpu ticks, memory,
  elapsed time), `kill <pid>` stops an app, `free` reports heap usage.

## Requirements

- Rust nightly with the `x86_64-unknown-none` target and `rust-src`
  (handled by `rust-toolchain.toml`).
- `qemu-system-x86_64`.
- A sibling builder crate that wraps the kernel into a disk image
  (`~/mvp-rust-os-builder`). Override its location with `BUILDER=`.

## Build and run

```bash
./scripts/build.sh        # kernel + BIOS image in $BUILDER/tmp
./scripts/run-qemu.sh     # starts QEMU, the repo server and the HTTPS proxy
```

`run-qemu.sh` sets up user networking so the guest reaches the host on
`10.0.2.2`, starts `scripts/serve-repo.sh` (port 8000) and
`scripts/webproxy.py` (port 8080) when those ports are free, and cleans them
up on exit. The data disk (`$BUILDER/tmp/mvp_os-data.img`) is created once and
kept, so `save` survives a reboot.

Type `help` in the terminal for the command list, and `help <command>` for one
command. The demo files in `/home/user` are a good starting point:

```
ls /home/user
type /home/user/readme.txt
edit /home/user/readme.txt
firefox /home/user/index.html
firefox /usr/share/firefox/form.html
```

## Tests

Two layers, both run by `scripts/ci.sh`:

**Host unit tests** (`host-tests/`) compile the pure modules (`font`, `png`,
`util`) into a normal std crate with `#[path]` and run `cargo test` for the
PNG inflate, the glyph tables, the glob matcher, the chmod parser, URL
encoding, text wrapping, image scaling and the find-in-page matcher. They
must run from outside the repo, because the kernel's `.cargo/config.toml`
sets `build-std` and the `no_std` target:

```bash
cd ~ && cargo test --manifest-path ~/mvp-rust-os/host-tests/Cargo.toml
```

**QEMU regression tests** drive a real boot over QMP: screen dumps, mouse
clicks, typing, and assertions on the COM1 log. Twenty-eight suites cover the
window manager (including Alt+Tab, Alt+F4 and right-click / Alt+Space window
menus), the file manager (including
multi-select, dragging onto a folder and its row and background context menus),
the mouse
wheel (both pointer paths), the
terminal (including pipes, globbing,
variables, scripts, the Hungarian layout, word deletion and pasting the
shared clipboard), the editor
(including find, undo and text selection), the browser
(layout, images, links, forms, find in page, bookmarks and saving, plus the
start page, accents, address/search bar, stop and back/forward history),
persistence, permissions and the process table. They live in
`~/mvp-rust-os-builder/tmp/` (`run-regression.sh` plus the
individual `*test.py` scripts). Every suite waits for the guest's
`desktop ready` log line before it starts driving input: QEMU only
registers the absolute pointer handler once the guest console is up, so
sending events earlier fails with "Input handler not found".
`run-chunk.sh name…` runs a subset and keeps each log in `~/logs/`.

```bash
bash ~/mvp-rust-os/scripts/ci.sh     # host tests, build, regression, network
```

The network suite (`scripts/run-net-tests.sh`) needs the repo server and the
proxy; it starts them itself.

## Layout

| Path | Contents |
| --- | --- |
| `src/main.rs` | boot, IDT/PIC/PIT, interrupt loop |
| `src/desktop.rs` | windows, taskbar, terminal, file manager, painting |
| `src/desktop/editor.rs` | text editor: caret, selection, find, undo, clipboard |
| `src/desktop/browser_logic.rs` | navigation, links, forms, find, bookmarks, save |
| `src/desktop/browser_view.rs` | browser painting: page flow, find bar, panel |
| `src/browser.rs` | HTML/CSS parsing, links, forms, images |
| `src/vfs.rs` | in-RAM filesystem, permissions, disk snapshots |
| `src/util.rs` | text wrapping, globbing, chmod, URL encoding, find matching |
| `src/font.rs` | 5x7 glyphs and accented letters for the desktop chrome |
| `src/text.rs` | outline text engine: bundled DejaVu faces, glyph cache, measure, wrap |
| `src/allocator.rs` | bump allocator with usage stats |
| `src/net.rs`, `src/pkg.rs` | smoltcp client and package manager |
| `host-tests/` | host-side unit tests for the pure modules |
| `scripts/` | build, run, CI, repo server, HTTPS proxy, network tests |
| `artifacts/` | screenshots used by this file and the docs |
