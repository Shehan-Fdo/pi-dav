# pi-dav-ui Setup Guide (3.5" MPI3501 SPI TFT + XPT2046 Touch)

`pi-dav-ui` runs directly on **Linux DRM/KMS** using Slint 1.19 (`backend-linuxkms`, `backend-linuxkms-libinput`, `renderer-software`) — no X11, no Wayland, no window manager, and no OpenGL/GPU libraries.

## 1. Install Minimal Runtime Packages on DietPi
```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends libinput10 libudev1 libxkbcommon0 libfontconfig1
```
*(Because `pi-dav-ui.service` runs as `root`, `libseat1` is not needed. If you prefer running non-root as `dietpi`, install `libseat1` and build with `--features non-root`.)*

## 2. Configure Landscape Rotation in `/boot/firmware/config.txt`
Slint's software renderer does **not** rotate in software — set rotation at the DRM driver level:
```ini
dtparam=spi=on
dtoverlay=piscreen,drm,speed=16000000,rotate=90
# Use rotate=270 if the screen is mounted upside down.
# Keep your existing dtoverlay=gpio-shutdown untouched.
```
Reboot after editing `config.txt`.

## 3. Unblank `fb1` & Find the SPI DRM Connector
Verify both framebuffers and DRM connectors:
```bash
ls -la /sys/class/drm/
echo 0 | sudo tee /sys/class/graphics/fb1/blank
```
If `pi-dav-ui` renders on HDMI (`/dev/fb0`) instead of the SPI TFT (`/dev/fb1`), uncomment `Environment=SLINT_DRM_OUTPUT=...` in `/etc/systemd/system/pi-dav-ui.service` and set it to the SPI connector name shown in `/sys/class/drm/` (commonly `SPI-1` or `card0-SPI-1` — check `ls /sys/class/drm/`).

## 4. Calibrate Resistive Touch (`ADS7846`) Without X11
Copy the template udev rule and reload:
```bash
sudo cp deploy/99-ads7846-cal.rules /etc/udev/rules.d/99-ads7846-cal.rules
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=input
```
Default matrix for `rotate=90` is `"0 -1 1 1 0 0 0 0 1"`. For `rotate=270`, use `"0 1 0 -1 0 1 0 0 1"`. Verify input device detection with:
```bash
sudo libinput list-devices | grep -A 8 -i ads7846
```

## 5. Build / Obtain `pi-dav-ui`
Because `backend-linuxkms-libinput` links against native C libraries (`libinput`, `libudev`, `xkbcommon`, `fontconfig`) via `pkg-config`, **GitHub Actions (`ubuntu-24.04-arm`)** is the cleanest build path:
- Run the **Build & Release** workflow manually with `build_ui = true` (or push a `v*` tag), then download `pi-dav-ui-aarch64-unknown-linux-gnu`.
- Copy to the Pi:
  ```bash
  sudo install -m 0755 pi-dav-ui-aarch64-unknown-linux-gnu /usr/local/bin/pi-dav-ui
  ```
*(Building directly on a 512 MB Pi Zero 2 W is not recommended due to RAM limits; if building on another ARM64 Linux host, install `libinput-dev libudev-dev libxkbcommon-dev libfontconfig-dev pkg-config` and run `cargo build --release -p pi-dav-ui`.)*

## 6. Enable the `systemd` Service
```bash
sudo cp deploy/pi-dav-ui.service /etc/systemd/system/pi-dav-ui.service
sudo systemctl daemon-reload
sudo systemctl enable --now pi-dav-ui
sudo systemctl status pi-dav-ui --no-pager
```

### Environment Variables (`pi-dav-ui.service`)
| Variable | Default | Purpose |
| --- | --- | --- |
| `SLINT_BACKEND` | `linuxkms-software` | Selects DRM/KMS CPU renderer |
| `SLINT_DRM_OUTPUT` | *(auto)* | Force SPI TFT connector instead of HDMI |
| `PI_DAV_UI_HDD_DEV` | `/dev/sda2` | Partition monitored for mount, space, I/O errors & Safe Eject |
| `PI_DAV_UI_BLANK_SECS` | `180` | Idle seconds before blanking `fb1` (`0` disables auto-blank) |
| `PI_DAV_UI_FB_BLANK` | `/sys/class/graphics/fb1/blank` | Sysfs blanking path |

## License Note
Headless `pi-dav` remains MIT-licensed with zero GUI dependencies. `pi-dav-ui` uses **Slint** under its open-source **GPL-3.0-only** license option.
