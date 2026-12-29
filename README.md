# pi-dav

Minimal, low-RAM WebDAV server in Rust (`axum` 0.8 + `tokio` + `dav-server` 0.12) built for a **512 MB RAM Raspberry Pi Zero 2 W running DietPi** (and any Debian/Ubuntu Linux box). Verified ARM64 stripped release binary: **~2.1 MB**.

## Quick Online Install (One-Line Wizard)
After pushing this repo to GitHub and publishing a release tag (e.g. `v0.1.0`), replace `YOUR_GITHUB_USER` in `install.sh` (or pass `--repo`) and run on any fresh Linux machine:

```bash
curl -fsSL https://raw.githubusercontent.com/YOUR_GITHUB_USER/pi-dav/main/install.sh | bash
```

The wizard automatically:
1. Detects architecture (`aarch64`, `armv7l`, `x86_64`) and downloads the matching release binary + verifies `SHA256SUMS.txt`.
2. Prompts interactively (works even with `curl ... | bash` via `/dev/tty`) for service user, shared folder, port, username, password (or generates a strong random password), worker threads, and lock system.
3. Configures `/etc/pi-dav.env` (`chmod 600`) and `/etc/systemd/system/pi-dav.service` (auto-setting `ProtectHome=false` for `/home/*` and `RequiresMountsFor=` for `/mnt/*` or `/media/*`).
4. Enables & starts `pi-dav`, runs a local `OPTIONS` health check, and prints both your **one-line `rclone config update` command** and a ready-to-paste **`rclone.conf`** block.

---

## Publishing Releases with GitHub Actions
Included workflow: `.github/workflows/release.yml`.

1. Create a GitHub repo named `pi-dav` and update `DEFAULT_REPO` inside `install.sh` to `your-username/pi-dav`.
2. Push this project:
   ```bash
   git init
   git add .
   git commit -m "Initial pi-dav release"
   git branch -M main
   git remote add origin https://github.com/YOUR_GITHUB_USER/pi-dav.git
   git push -u origin main
   ```
3. Tag a release to trigger automatic builds for **ARM64 (`aarch64-unknown-linux-gnu`)**, **ARMv7 (`armv7-unknown-linux-gnueabihf`)**, and **x86_64 (`x86_64-unknown-linux-gnu`)** plus `SHA256SUMS.txt`:
   ```bash
   git tag v0.1.0
   git push origin v0.1.0
   ```

---

## Manual Cross-Compile from Windows (PowerShell)
Your code is 100% compiled by `rustc`. `cargo-zigbuild` only borrows Zig's built-in `zig cc` linker so you don't need Docker or a separate ARM GCC toolchain.

```powershell
# 1. One-time setup
winget install zig.zig
cargo install --locked cargo-zigbuild
rustup target add aarch64-unknown-linux-gnu
# (for 32-bit Pi instead: rustup target add armv7-unknown-linux-gnueabihf)

# 2. Required if your Windows username has spaces (e.g. "Laptop Outlet"):
$env:CARGO_ZIGBUILD_CACHE_DIR = "C:\zigcache"
#    Make permanent: setx CARGO_ZIGBUILD_CACHE_DIR C:\zigcache

# 3. Build release binary (pin glibc: .2.36 for Debian Bookworm, .2.31 for Bullseye)
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36

# 4. Copy binary & install wizard to your Pi
scp "target\aarch64-unknown-linux-gnu\release\pi-dav" dietpi@dietpi.local:/tmp/pi-dav
scp install.sh dietpi@dietpi.local:/tmp/install.sh
```
Then on the Pi:
```bash
sudo bash /tmp/install.sh --bin /tmp/pi-dav
```

---

## `rclone` Setup & Small-File Upload Tuning

### Connect Cleanly (Avoids `401 Unauthorized` / Double-Obscuring)
```cmd
rclone config update pi-dav type webdav url http://dietpi.local:8080/ vendor other user vaultuser pass "YOUR_PASSWORD"
rclone lsd pi-dav:
```
(Or see `clients/rclone.conf.example` to wrap your existing `[pi-crypt]` remote.)

### Uploading Thousands of Small Images (e.g. 3,000 × 10 KB–1 MB)
```cmd
rclone copy "F:\path\to\images" pi-crypt:images --transfers 2 --checkers 4 --timeout 2m --retries 5 -P
```
- **Why `--transfers 2`?** Higher concurrency thrashes a spinning USB 2.0 HDD and saturates 2.4 GHz Wi-Fi, causing timeouts that look like network drops.
- **Disable Wi-Fi power saving on DietPi** if you see latency spikes:
  ```bash
  sudo iw dev wlan0 set power_save off
  ```
- **HDD filesystem & power**: Prefer **`ext4` mounted with `noatime`** over `ntfs-3g`. Use a powered USB hub if a bus-powered laptop HDD drops out during heavy writes.
- **Folder tip**: 3,000 files in one folder works, but generates a ~2–4 MB XML `PROPFIND` response when listed; grouping by year/month keeps mobile apps snappy.

---

## Client Quirks
- **Windows Explorer**: Blocks Basic Auth over plain `http://` by default. Put Caddy/Nginx HTTPS in front, or (trusted LAN only) set `BasicAuthLevel` = `2` (DWORD) under `HKLM\SYSTEM\CurrentControlSet\Services\WebClient\Parameters` and restart `WebClient`. Same key caps single downloads at 50 MB via `FileSizeLimitInBytes`.
- **iOS / iPadOS Files app**: Connect to `http://dietpi.local:8080/` as **Registered User**. Default `DAV_LOCK_SYSTEM=mem` handles the `LOCK`/`UNLOCK` handshake.
- **Linux (`davfs2` / GVFS)**: GVFS uses `dav://dietpi.local:8080/`. For `davfs2`, add credentials to `~/.davfs2/secrets` and run `mount -t davfs http://dietpi.local:8080 /mnt/pi`.
- **Android (Round Sync / Owlfiles / Solid Explorer)**: Import the `[pi-dav]` + `[pi-crypt]` config in Round Sync, or connect over WebDAV with HTTPS/TLS disabled for LAN HTTP.

---

## Troubleshooting Cheat Sheet
| Symptom | Fix |
| --- | --- |
| `failed to select a version for dav-server ... feature fakels` | `memls` and `fakels` are built into `dav-server` 0.12; keep `features = ["localfs", "proppatch"]` only. |
| `'C:\Users\Laptop' is not recognized` during `cargo zigbuild` | Set `$env:CARGO_ZIGBUILD_CACHE_DIR = "C:\zigcache"` (space-free path). |
| `401 Unauthorized` in `rclone` even though `curl` returns `200 OK` | Run `rclone config update pi-dav user vaultuser pass "YOUR_PASSWORD"` to avoid plain-text or double-obscured password in `rclone.conf`. |
| `pi-dav` exits claiming `/home/dietpi` doesn't exist | Set `ProtectHome=false` and `ReadWritePaths=/home/dietpi` in `/etc/systemd/system/pi-dav.service`, then `sudo systemctl daemon-reload && sudo systemctl restart pi-dav`. |
| Rotating your password | Edit `DAV_PASS` in `/etc/pi-dav.env`, run `sudo systemctl restart pi-dav`, then re-run `rclone config update pi-dav pass "NEW_PASSWORD"`. |
| Check live logs & RAM usage | `journalctl -u pi-dav -f` and `sudo systemctl status pi-dav --no-pager` |
