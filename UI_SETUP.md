# pi-dav-ui Setup Guide (3.5" MPI3501 SPI TFT + ADS7846/XPT2046 Touch)

`pi-dav-ui` runs directly on **Linux DRM/KMS** using Slint 1.19 (`backend-linuxkms`, `backend-linuxkms-libinput`, `renderer-software`) — no X11, no Wayland, no window manager, and no OpenGL/GPU libraries.

## Features (v0.2)

* **Apple-style Dark & Light themes** with inline **Lucide-style vector icons** (zero icon-font bloat).

* **5 resistive-touch-friendly tabs**: `Status` · `Files` · `Wi-Fi` · `Sys` · `Settings`.

* **Status**: Live WebDAV URL card (with **LAN / Tailscale** QR toggle when Tailscale is installed), root HDD mount detection (`/dev/sda2` mounted at `/`), live R/W MB/s, CPU temp/load, RAM, uptime, amber `LOW PWR` badge, and periodic `dmesg` **Storage Health** warning banner.

* **Files**: Paged explorer (4 rows/page), **Sort** cycle (`Name` / `Size` / `New`), **Quick Share** QR (files + streaming `.zip` folders), **Quick Drop** QR (Phone → Pi upload), and tap-to-preview overlay:

  * **Text / Markdown / Code**: Paged viewer (64 KB cap) with line numbers and **Wrap / Raw** toggle.

  * **Images** (`.jpg`, `.png`, `.webp`): Decoded and resized to fit `480×320` (files > 20 MB skipped for RAM safety).

  * **Videos**: Metadata card via `ffprobe` when installed (playback is intentionally disabled on 16 MHz SPI TFT due to \~5–6 FPS bus ceiling and no audio).

* **Wi-Fi**: Network scanner & switcher (`wpa_cli`), `No Sleep` (`power_save off`) toggle, and mini on-screen QWERTY/`123`/`⇧`/`Show`/`Hide` keyboard.

* **Sys**: `Server Logs` (`journalctl -u pi-dav`), **Active Shares** manager (`Revoke` / `Revoke All`), `Rescan HDD`, root-protected `Eject HDD`, `Sleep Display`, and 2-tap confirm `Reboot Pi` / `Shut Down`.

* **Settings** (persisted to `/etc/pi-dav-ui.conf`): Appearance (`Dark` / `Light`), `Hidden Files` toggle (dotfiles), `Display Sleep` (`1m` / `3m` / `5m` / `Off`), default Quick Share expiry (`5m` / `15m` / `1h` / `1×`), and software dimming `Brightness` (`Low` / `Med` / `High`).

## 1. Install Minimal Runtime Packages on DietPi

```
sudo apt-get update
sudo apt-get install -y --no-install-recommends libinput10 libudev1 libxkbcommon0 libfontconfig1

```

*(Optional: install `ffmpeg` if you want `ffprobe` resolution/duration/codec metadata on video files. Because `pi-dav-ui.service` runs as `root`, `libseat1` is not needed; for non-root, install `libseat1` and build with `--features non-root`.)*

## 2. Configure Landscape Rotation in `/boot/firmware/config.txt`

Slint's software renderer does **not** rotate in software — set rotation at the DRM driver level:

```
dtparam=spi=on
dtoverlay=piscreen,drm,speed=16000000,rotate=90
# Use rotate=270 if the screen is mounted upside down.
# Keep your existing dtoverlay=gpio-shutdown untouched.

```

Reboot after editing `config.txt`.

## 3. Unblank `fb1` & Find the SPI DRM Connector

Verify both framebuffers and DRM connectors:

```
ls -la /sys/class/drm/
echo 0 | sudo tee /sys/class/graphics/fb1/blank

```

If `pi-dav-ui` renders on HDMI (`/dev/fb0`) instead of the SPI TFT (`/dev/fb1`), uncomment `Environment=SLINT_DRM_OUTPUT=...` in `/etc/systemd/system/pi-dav-ui.service` and set it to the SPI connector name shown in `/sys/class/drm/`.

## 4. Calibrate Resistive Touch (`ADS7846`) Without X11

Copy the udev rule template and reload:

```
sudo cp deploy/99-ads7846-cal.rules /etc/udev/rules.d/99-ads7846-cal.rules
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=input

```

The bundled rule uses a verified landscape matrix for `rotate=90` on MPI3501 panels where X is inverted and X/Y are not swapped:

```
SUBSYSTEM=="input", KERNEL=="event*", ATTRS{name}=="ADS7846 Touchscreen", ENV{LIBINPUT_CALIBRATION_MATRIX}="-1.1301 0 1.0698 0 1.1424 -0.0704 0 0 1"

```

Verify input detection with:

```
sudo libinput list-devices | grep -A 8 -i ads7846

```

If corners feel mirrored or rotated on a different panel revision, capture the 4 raw corners with `sudo evtest /dev/input/event1` (top-left → top-right → bottom-right → bottom-left) and recompute the affine matrix.

## 5. Build / Obtain `pi-dav-ui`

Because `backend-linuxkms-libinput` links against native C libraries (`libinput`, `libudev`, `xkbcommon`, `fontconfig`) via `pkg-config`, **GitHub Actions (`ubuntu-24.04-arm`)** is the cleanest build path:

* Run **Actions → Build & Release → Run workflow** with `build_ui = true` (or push a `v*` tag), then download both `pi-dav-aarch64-unknown-linux-gnu` and `pi-dav-ui-aarch64-unknown-linux-gnu`.

* Install both on the Pi:

  ```
  sudo install -m 0755 pi-dav-aarch64-unknown-linux-gnu /usr/local/bin/pi-dav
  sudo install -m 0755 pi-dav-ui-aarch64-unknown-linux-gnu /usr/local/bin/pi-dav-ui
  
  ```

## 6. Enable the `systemd` Service

```
sudo cp deploy/pi-dav-ui.service /etc/systemd/system/pi-dav-ui.service
sudo systemctl daemon-reload
sudo systemctl enable --now pi-dav-ui
sudo systemctl status pi-dav-ui --no-pager

```

### Environment Variables (`pi-dav-ui.service`)

| Variable | Default | Purpose | 
| ----- | ----- | ----- | 
| `SLINT_BACKEND` | `linuxkms-software` | Selects DRM/KMS CPU renderer | 
| `SLINT_DRM_OUTPUT` | *(auto)* | Force SPI TFT connector instead of HDMI | 
| `PI_DAV_UI_HDD_DEV` | `/dev/sda2` | Partition monitored for mount, space, I/O errors & Safe Eject | 
| `PI_DAV_UI_BLANK_SECS` | `180` | Initial idle seconds before blanking `fb1` (`0` disables auto-blank; overridden by `/etc/pi-dav-ui.conf` once saved in Settings) | 
| `PI_DAV_UI_FB_BLANK` | `/sys/class/graphics/fb1/blank` | Sysfs blanking path | 
| `PI_DAV_SOCK` | `/run/pi-dav/pi-dav.sock` | Local Unix control socket shared with `pi-dav` | 

*(Memory limits default to `MemoryHigh=96M` / `MemoryMax=160M` to give headroom when decoding and resizing large phone JPEGs.)*


> **Note:** Make sure `pi-dav.service` has `RuntimeDirectory=pi-dav` and `Environment=PI_DAV_SOCK=/run/pi-dav/pi-dav.sock` under `[Service]` so `ProtectSystem=strict` does not block socket creation (`Read-only file system`).

## License Note

Headless `pi-dav` remains MIT-licensed with zero GUI dependencies. `pi-dav-ui` uses **Slint** under its open-source **GPL-3.0-only** license option.
