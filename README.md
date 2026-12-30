# pi-dav

A minimal, low-RAM WebDAV server written in Rust (`axum` + `tokio` + `dav-server`) designed for **512 MB RAM single-board computers** like the Raspberry Pi Zero 2 W running DietPi, as well as any Debian/Ubuntu Linux machine.

* **~2.2 MB** stripped ARM64 binary (pure Rust, zero OpenSSL/C dependencies)
* **Single-digit MB idle RAM**, tuned for 2 Tokio worker threads and 64 KiB streaming I/O
* **Full WebDAV compliance**: `OPTIONS`, `GET`, `HEAD`, `PUT`, `DELETE`, `MKCOL`, `COPY`, `MOVE`, `PROPFIND`, `PROPPATCH`, `LOCK`, `UNLOCK`, and HTTP `Range` (`206 Partial Content`)
* **Quick Share (`GET /s/{token}`)**: Temporary unauthenticated download links for files and folders (folders stream on the fly as uncompressed `Store`-mode `.zip` archives with zero temp files on disk)
* **Reverse Quick Drop (`GET /u/{token}`)**: Temporary mobile upload page that streams phone uploads directly into any shared folder via `POST /u/{token}/upload`
* **Root-only Unix control socket** (`/run/pi-dav/pi-dav.sock`, `0600`) for managing temporary share/drop links locally without exposing admin routes over Wi-Fi
* **Cross-platform client compatibility**: works with `rclone`, Windows Explorer, Linux (`davfs2` / GVFS), Android (Round Sync / Owlfiles / Solid Explorer), and iOS/iPadOS (Files app)
* **Constant-time Basic Auth** via CLI flags or environment variables—no hardcoded secrets
* **Graceful shutdown** on `Ctrl+C` and `SIGTERM`

## Quick Install (Linux)

Run the interactive setup wizard on your Raspberry Pi or Linux server:

```bash
curl -fsSL https://raw.githubusercontent.com/Shehan-Fdo/pi-dav/main/install.sh | bash
```

The wizard will:

1. Detect your CPU architecture (`aarch64`, `armv7l`, or `x86_64`) and download the matching release binary with SHA256 verification.
2. Prompt for the service user, shared folder, port, username, and password (or generate a strong random password).
3. Configure `/etc/pi-dav.env` (`chmod 600`) and `/etc/systemd/system/pi-dav.service` (with automatic `ProtectHome` and `RequiresMountsFor` handling).
4. Start the service, run a local `OPTIONS` health check, and print your ready-to-use `rclone` config snippet.

## Manual Configuration

| Environment Variable | CLI Flag | Default | Description |
| --- | --- | --- | --- |
| `DAV_ROOT` | `--root` | *(required)* | Directory to serve over WebDAV |
| `DAV_BIND` | `--bind` | `0.0.0.0` | Listen address |
| `DAV_PORT` | `--port` | `8080` | TCP port |
| `DAV_USER` | `--user` | *(required)* | Basic Auth username |
| `DAV_PASS` | `--pass` | *(required)* | Basic Auth password |
| `DAV_WORKERS` | `--workers` | `2` | Tokio worker threads (`1–8`) |
| `DAV_LOCK_SYSTEM` | `--lock-system` | `mem` | `mem` (full RFC 4918 locking) or `fake` (~0 RAM) |
| `DAV_READ_BUF_SIZE` | `--read-buf-size` | `65536` | Read buffer size in bytes for streaming |
| `DAV_PREFIX` | `--prefix` | `""` | Optional URL path prefix to strip (e.g. `/webdav`) |
| `DAV_AUTOINDEX` | `--autoindex` | `false` | Serve basic HTML directory listings in browsers |
| `PI_DAV_SOCK` | `--sock` | `/run/pi-dav/pi-dav.sock` | Root-only Unix control socket for Quick Share / Drop |

Example `curl` smoke test:

```bash
curl -i -X OPTIONS -u vaultuser:YOUR_PASSWORD http://dietpi.local:8080/
```

Expected: `HTTP/1.1 200 OK` with `dav: 1, 2`, `ms-author-via: DAV`, and `accept-ranges: bytes`.

## Quick Share & Quick Drop Control Protocol

`pi-dav` listens on `/run/pi-dav/pi-dav.sock` (mode `0600`) with a minimal tab-separated line protocol used by `pi-dav-ui` (or local admin scripts):

| Command | Format | Response |
| --- | --- | --- |
| Create share | `CREATE_SHARE\t<ttl_secs>\t<max_dl_or_0>\t<path>` | `OK\t<token>\t<expires_at>` |
| Create upload drop | `CREATE_DROP\t<ttl_secs>\t<folder_path>` | `OK\t<token>\t<expires_at>` |
| List active tokens | `LIST` | `OK\t<tok>\|<kind>\|<rem_s>\|<hits>\|<name>;...` |
| Revoke one | `REVOKE\t<token>` | `OK\trevoked` |
| Revoke all | `REVOKE_ALL` | `OK\t<count>` |


> **Systemd tip:** Under `ProtectSystem=strict`, add `RuntimeDirectory=pi-dav` and `Environment=PI_DAV_SOCK=/run/pi-dav/pi-dav.sock` to `pi-dav.service` (systemd creates `/run/pi-dav/` owned by the service user so the socket binds cleanly without `os error 30`).

## `rclone` Setup

Add the WebDAV remote cleanly (avoids plain-text or double-obscured password errors):

```bash
rclone config update pi-dav type webdav url http://<PI_HOST>:8080/ vendor other user vaultuser pass "YOUR_PASSWORD"
rclone lsd pi-dav:
```

To wrap an existing `rclone` `crypt` remote around it:

```ini
[pi-crypt]
type = crypt
remote = pi-dav:
filename_encryption = standard
directory_name_encryption = true
password = YOUR_EXISTING_OBSCURED_CRYPT_PASSWORD
password2 = YOUR_EXISTING_OBSCURED_CRYPT_SALT
```

### Tuning for Large Small-File Uploads (e.g., Photos)

On a Raspberry Pi Zero 2 W with 2.4 GHz Wi-Fi and a USB 2.0 HDD, keep concurrency low to prevent timeouts and disk thrashing:

```bash
rclone copy <src> pi-crypt:<dest> --transfers 2 --checkers 4 --timeout 2m --retries 5 -P
```

* Disable Wi-Fi power saving on DietPi if you see latency spikes: `sudo iw dev wlan0 set power_save off`
* Prefer **`ext4` mounted with `noatime`** over `ntfs-3g` for much lower CPU usage and faster file creation.
* Use a powered USB hub if a bus-powered spinning HDD disconnects under heavy writes.

## Client Notes

* **Windows Explorer**: Blocks Basic Auth over plain `http://` by default. Use HTTPS (e.g. Caddy/Nginx) or, on a trusted LAN only, set `BasicAuthLevel` = `2` (DWORD) under `HKLM\SYSTEM\CurrentControlSet\Services\WebClient\Parameters` and restart `WebClient`. The same key caps single downloads at 50 MB via `FileSizeLimitInBytes`.
* **iOS / iPadOS Files**: Tap **Connect to Server**, enter `http://<PI_HOST>:8080/`, and sign in as **Registered User**. Default `--lock-system mem` satisfies the `LOCK`/`UNLOCK` handshake Files expects.
* **Linux (`davfs2` / GVFS)**: GVFS connects directly via `dav://<PI_HOST>:8080/`. For `davfs2`, store credentials in `~/.davfs2/secrets` and run `mount -t davfs http://<PI_HOST>:8080 /mnt/pi`.
* **Android (Round Sync / Owlfiles / Solid Explorer)**: Import the `[pi-dav]` + `[pi-crypt]` config in Round Sync, or connect over WebDAV with TLS/HTTPS disabled for LAN HTTP.

## Building from Source

```bash
cargo build --release
```

### Cross-Compiling from Windows (`cargo-zigbuild`)

```powershell
winget install zig.zig
cargo install --locked cargo-zigbuild
rustup target add aarch64-unknown-linux-gnu

# If your Windows user path contains spaces, set a space-free cache directory:
$env:CARGO_ZIGBUILD_CACHE_DIR = "C:\zigcache"

cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36
```

(Use `armv7-unknown-linux-gnueabihf` for 32-bit ARM systems.)

## Optional Touch GUI (`pi-dav-ui`)

See [UI\_SETUP.md](https://www.google.com/search?q=UI_SETUP.md) for the optional 480×320 **Apple-style Slint LinuxKMS** dashboard (no X11/Wayland) with 5 tabs (`Status · Files · Wi-Fi · Sys · Settings`), Dark/Light themes, Lucide vector icons, paged Text/Code + Image + Video metadata previews, **Quick Share & Quick Drop QR codes**, **Active Shares** manager, **Storage Health** warnings, **Tailscale** IP toggle, Wi-Fi picker with on-screen keyboard, root-safe eject protection, and idle auto-blanking.

## License

MIT
