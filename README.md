# CSV Reader

[English](README.md) | [简体中文](README.zh-CN.md)

A cross-platform desktop app for reading, searching, editing, and exporting large delimited-text files. CSV Reader uses a native egui window and Rust to keep multi-gigabyte files responsive without loading all file data into physical memory.

![CSV Reader main interface](screenshot-main.png)

## Features

- Memory-mapped file access with an in-memory row-offset index
- Virtual scrolling that renders only visible rows
- Parallel, case-sensitive or case-insensitive search with column filtering
- Full-cell detail view with capped table previews for large values
- Row and column selection, cell editing, and continuous-range export
- Automatic delimiter detection for comma, tab, semicolon, and pipe
- Automatic encoding detection for UTF-8, UTF-16 LE/BE, GBK/GB18030, Big5, Japanese/Korean encodings, and common legacy single-byte encodings

![CSV Reader search results](screenshot-search.png)

## Download and Install

Download platform packages from [GitHub Releases](https://github.com/fulracoco/csv_reader/releases).

### Windows

Use the `x64` installer on most PCs and `arm64` on Windows ARM devices. The native UI has no WebView2 runtime dependency.

### macOS

Use `aarch64.dmg` on Apple Silicon (M1 or newer) and `x64.dmg` on Intel Macs. Current GitHub builds are not signed or notarized by Apple, so Gatekeeper may report that the developer cannot be verified or that the app is damaged.

After dragging **CSV Reader** to Applications, first Control-click the app and choose **Open**. If it is still blocked, run:

```bash
xattr -dr com.apple.quarantine "/Applications/CSV Reader.app"
```

Only bypass quarantine for packages downloaded from this repository's official Releases page.

### Linux

Choose the package matching your architecture: `.deb` for Debian-based distributions or `.AppImage` for a portable build. Make an AppImage executable before launching it:

```bash
chmod +x CSV.Reader_*.AppImage
```

## Usage

| Action | How |
|---|---|
| Open a file | Click **Open** or press `Ctrl/Cmd+O` |
| Search | Press `Ctrl/Cmd+F`, enter a query, choose a column, then press `Enter` |
| Inspect a cell | Click a cell to open the full-content panel |
| Edit a cell | Double-click a cell, or open it and click **Edit** |
| Select rows/columns | Click row numbers or headers; use Shift for a range and Ctrl/Cmd to toggle |
| Export | Click **Export**, choose columns and a continuous row range, then save |
| Change density | Choose a row height from the **Density** menu |

## Development

### Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) stable toolchain
- Native window dependencies for the target platform (Linux builds use X11/Wayland development headers).

On Ubuntu/Debian, install the dependencies used by CI:

```bash
sudo apt install libx11-dev libxi-dev libxrandr-dev libxcursor-dev \
  libxinerama-dev libwayland-dev libxkbcommon-dev
```

### Run Locally

```bash
git clone https://github.com/fulracoco/csv_reader.git csv-reader
cd csv-reader
cargo run
```

### Commands

| Command | Purpose |
|---|---|
| `cargo run` | Start the native egui development app |
| `cargo build --release` | Build an optimized native binary |
| `cargo build --release` then `cargo packager --release` | Build and package the current platform |
| Edit `version` in `Cargo.toml` | Update the single application version source |
| `cargo test` | Compile and run Rust tests |

## Web API and Docker

The repository also provides a standalone `csv-server` binary. It reuses the desktop application's CSV parsing, encoding detection, memory mapping, search, edit, and export engine without linking the native window stack.

Run it locally:

```bash
cargo run --no-default-features --features server --bin csv-server
```

Open `http://localhost:8080` to use the built-in web interface. The server listens on `0.0.0.0:8080`, stores uploads in `./data`, and accepts files up to 10 GiB by default. Override these settings with `CSV_SERVER_BIND`, `CSV_DATA_DIR`, and `CSV_MAX_UPLOAD_BYTES`.

Build and run the container:

```bash
docker build -t csv-reader-server .
docker run --rm -p 8080:8080 -v csv-reader-data:/data csv-reader-server
```

Or use Docker Compose:

```bash
docker compose up -d --build
docker compose logs -f web
```

Override the published port and upload limit with `CSV_READER_PORT` and `CSV_MAX_UPLOAD_BYTES` when needed.

Upload a file and use the returned `id` for subsequent API requests:

```bash
curl -F "file=@example.csv" http://localhost:8080/api/files
curl "http://localhost:8080/api/files/FILE_ID/rows?start=0&count=100&col_start=0&col_count=20"
```

The API also exposes cell read/update, search, export creation, and streamed export download endpoints. This is a single-instance foundation; add authentication, tenant isolation, quotas, cancellation, and expired-file cleanup before exposing it publicly.

## Architecture

| Path | Responsibility |
|---|---|
| `src/app.rs` | Native egui UI, virtual grid, interaction, search, editing, and export |
| `src/csv_engine.rs` | Memory mapping, indexing, parsing, caching, search, edit, and export |
| `icons/` | Desktop and platform application icons |
| `.github/workflows/build.yml` | Cross-platform builds and GitHub Release publishing |

The file is memory-mapped, and a one-pass scan records each row's byte offset. Visible rows are parsed on demand and retained in a 500-row cache. Search scans rows in parallel without creating a persistent search index; the UI returns at most 500 matches.

## Performance Notes

- Tested with files larger than 2 GB and datasets containing 10 million rows.
- Row offsets use 4 bytes for files up to 4 GiB and 8 bytes for larger files, so 10 million rows require about 40 MB or 80 MB for the index.
- Export streams rows to a UTF-8 CSV with a BOM and does not retain the full export in memory.
- Editing streams a rewrite through a temporary file in the same directory and keeps only the target row in memory; replacement requires free disk space close to the source file size.
- Indexing and search speed depend on storage, encoding, row width, and CPU resources.

## License

MIT
