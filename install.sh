#!/usr/bin/env bash
set -euo pipefail

# pi-dav online & local installer wizard for Linux (DietPi / Raspberry Pi OS / Debian / Ubuntu)
#
# One-line online install (after pushing this repo to GitHub and publishing a v* release):
#   curl -fsSL https://raw.githubusercontent.com/YOUR_GITHUB_USER/pi-dav/main/install.sh | bash
#
# Or with an explicit repo/version/local binary:
#   curl -fsSL https://raw.githubusercontent.com/YOUR_GITHUB_USER/pi-dav/main/install.sh | bash -s -- --repo YOUR_GITHUB_USER/pi-dav
#   sudo ./install.sh --bin /path/to/pi-dav

DEFAULT_REPO="YOUR_GITHUB_USER/pi-dav"
REPO="${PI_DAV_REPO:-$DEFAULT_REPO}"
VERSION="${PI_DAV_VERSION:-latest}"
BIN_SRC=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin)
      BIN_SRC="${2:-}"
      shift 2
      ;;
    --repo)
      REPO="${2:-}"
      shift 2
      ;;
    --version)
      VERSION="${2:-}"
      shift 2
      ;;
    -h|--help)
      echo "Usage: install.sh [--repo owner/repo] [--version v0.1.0|latest] [--bin /path/to/pi-dav]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1"
      exit 1
      ;;
  esac
done

# Ensure we have sudo/root when writing to /usr/local/bin and /etc
SUDO=""
if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
  if command -v sudo &>/dev/null; then
    SUDO="sudo"
  else
    echo "Error: Please run as root or install sudo."
    exit 1
  fi
fi

# Helper: read from /dev/tty so interactive prompts work even with `curl ... | bash`
prompt() {
  local message="$1"
  local default_val="$2"
  local result=""
  if [[ -r /dev/tty ]]; then
    read -r -p "$message [$default_val]: " result </dev/tty || true
  fi
  echo "${result:-$default_val}"
}

prompt_secret() {
  local message="$1"
  local result=""
  if [[ -r /dev/tty ]]; then
    read -r -s -p "$message: " result </dev/tty || true
    echo "" >/dev/tty
  fi
  echo "$result"
}

detect_target() {
  local arch
  arch="$(uname -m)"
  case "$arch" in
    aarch64|arm64) echo "aarch64-unknown-linux-gnu" ;;
    armv7l|armv7)  echo "armv7-unknown-linux-gnueabihf" ;;
    x86_64|amd64)  echo "x86_64-unknown-linux-gnu" ;;
    *)
      echo ""
      ;;
  esac
}

echo ""
echo "========================================"
echo "       pi-dav Setup Wizard"
echo "========================================"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

# 1. Locate, download, or build the pi-dav binary
SCRIPT_DIR=""
if [[ -n "${BASH_SOURCE[0]:-}" ]] && [[ -f "${BASH_SOURCE[0]}" ]]; then
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi

if [[ -z "$BIN_SRC" ]] && [[ -n "$SCRIPT_DIR" ]]; then
  for candidate in \
    "$SCRIPT_DIR/pi-dav" \
    "$SCRIPT_DIR/target/release/pi-dav" \
    "/tmp/pi-dav"
  do
    if [[ -x "$candidate" ]]; then
      BIN_SRC="$candidate"
      break
    fi
  done
fi

if [[ -z "$BIN_SRC" ]] || [[ ! -f "$BIN_SRC" ]]; then
  TARGET="$(detect_target)"
  if [[ -n "$TARGET" ]] && [[ "$REPO" != "YOUR_GITHUB_USER/pi-dav" ]] && command -v curl &>/dev/null; then
    if [[ "$VERSION" == "latest" ]]; then
      BASE_URL="https://github.com/$REPO/releases/latest/download"
    else
      BASE_URL="https://github.com/$REPO/releases/download/$VERSION"
    fi
    ASSET="pi-dav-$TARGET"
    echo "Downloading $ASSET from $REPO ($VERSION)..."
    curl -fsSL "$BASE_URL/$ASSET" -o "$TMP_DIR/$ASSET"

    if curl -fsSL "$BASE_URL/SHA256SUMS.txt" -o "$TMP_DIR/SHA256SUMS.txt" 2>/dev/null && command -v sha256sum &>/dev/null; then
      echo "Verifying SHA256 checksum..."
      (cd "$TMP_DIR" && grep " $ASSET\$" SHA256SUMS.txt | sha256sum -c -)
    fi

    chmod +x "$TMP_DIR/$ASSET"
    BIN_SRC="$TMP_DIR/$ASSET"
  elif [[ -n "$SCRIPT_DIR" ]] && [[ -f "$SCRIPT_DIR/Cargo.toml" ]] && command -v cargo &>/dev/null; then
    echo "Building pi-dav from source with cargo..."
    (cd "$SCRIPT_DIR" && cargo build --release)
    BIN_SRC="$SCRIPT_DIR/target/release/pi-dav"
  elif [[ -x "/usr/local/bin/pi-dav" ]]; then
    echo "Using existing binary at /usr/local/bin/pi-dav"
    BIN_SRC="/usr/local/bin/pi-dav"
  else
    echo "Error: No prebuilt binary found and GitHub repo is not set."
    echo "Either:"
    echo "  1) Replace DEFAULT_REPO in install.sh with your GitHub username/repo and publish a v* release, OR"
    echo "  2) Pass --repo <owner>/<repo>, OR"
    echo "  3) Pass --bin /path/to/pi-dav"
    exit 1
  fi
fi

echo "Using binary: $BIN_SRC"
echo ""

# 2. Interactive configuration
DEFAULT_USER="${SUDO_USER:-$(whoami)}"
if [[ "$DEFAULT_USER" == "root" ]] && id "dietpi" &>/dev/null; then
  DEFAULT_USER="dietpi"
fi

RUN_USER="$(prompt "Service user" "$DEFAULT_USER")"
if ! id "$RUN_USER" &>/dev/null; then
  echo "Error: User '$RUN_USER' does not exist."
  exit 1
fi
RUN_GROUP="$(id -gn "$RUN_USER")"
USER_HOME="$(eval echo "~$RUN_USER")"

DAV_ROOT="$(prompt "Directory to share over WebDAV" "$USER_HOME")"
if [[ ! -d "$DAV_ROOT" ]]; then
  CREATE_DIR="$(prompt "Directory '$DAV_ROOT' does not exist. Create it? (y/N)" "n")"
  if [[ "${CREATE_DIR,,}" == "y" ]]; then
    $SUDO mkdir -p "$DAV_ROOT"
    $SUDO chown "$RUN_USER:$RUN_GROUP" "$DAV_ROOT"
  else
    echo "Aborted."
    exit 1
  fi
fi
DAV_ROOT="$(realpath "$DAV_ROOT")"

DAV_PORT="$(prompt "Port" "8080")"
DAV_USER="$(prompt "WebDAV username" "vaultuser")"
DAV_PASS="$(prompt_secret "WebDAV password (leave blank to auto-generate)")"
if [[ -z "$DAV_PASS" ]]; then
  if command -v openssl &>/dev/null; then
    DAV_PASS="$(openssl rand -base64 18 | tr -d '/+=' | head -c 20)"
  else
    DAV_PASS="$(tr -dc 'A-Za-z0-9' </dev/urandom | head -c 20)"
  fi
  echo "Generated random password."
fi

DAV_WORKERS="$(prompt "Tokio worker threads (keep 2 on 512 MB Pi)" "2")"
DAV_LOCK_SYSTEM="$(prompt "Lock system (mem/fake)" "mem")"

# 3. Install binary
if [[ "$(realpath "$BIN_SRC")" != "/usr/local/bin/pi-dav" ]]; then
  $SUDO install -m 0755 "$BIN_SRC" /usr/local/bin/pi-dav
else
  $SUDO chmod 0755 /usr/local/bin/pi-dav
fi

# 4. Write /etc/pi-dav.env
$SUDO tee /etc/pi-dav.env > /dev/null << EOF
DAV_ROOT=$DAV_ROOT
DAV_BIND=0.0.0.0
DAV_PORT=$DAV_PORT
DAV_USER=$DAV_USER
DAV_PASS=$DAV_PASS
DAV_WORKERS=$DAV_WORKERS
DAV_LOCK_SYSTEM=$DAV_LOCK_SYSTEM
DAV_READ_BUF_SIZE=65536
DAV_AUTOINDEX=false
EOF
$SUDO chmod 600 /etc/pi-dav.env

# 5. Write /etc/systemd/system/pi-dav.service
PROTECT_HOME="true"
if [[ "$DAV_ROOT" == /home* ]]; then
  PROTECT_HOME="false"
fi

REQUIRES_MOUNTS=""
if [[ "$DAV_ROOT" == /mnt/* ]] || [[ "$DAV_ROOT" == /media/* ]]; then
  MOUNT_BASE="$(echo "$DAV_ROOT" | cut -d/ -f1-3)"
  REQUIRES_MOUNTS="RequiresMountsFor=$MOUNT_BASE"
fi

$SUDO tee /etc/systemd/system/pi-dav.service > /dev/null << EOF
[Unit]
Description=pi-dav minimal WebDAV server
After=network-online.target local-fs.target
Wants=network-online.target
$REQUIRES_MOUNTS

[Service]
Type=simple
User=$RUN_USER
Group=$RUN_GROUP
EnvironmentFile=/etc/pi-dav.env
ExecStart=/usr/local/bin/pi-dav
Restart=on-failure
RestartSec=3
KillSignal=SIGTERM
TimeoutStopSec=10
MemoryHigh=64M
MemoryMax=128M
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=$PROTECT_HOME
ReadWritePaths=$DAV_ROOT

[Install]
WantedBy=multi-user.target
EOF

# 6. Enable & start
$SUDO systemctl daemon-reload
$SUDO systemctl enable --now pi-dav

# 7. Health check
sleep 1
LAN_IP="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
HOST_LOCAL="$(hostname 2>/dev/null | tr '[:upper:]' '[:lower:]').local"
HOST_DISPLAY="${LAN_IP:-$HOST_LOCAL}"

echo ""
if $SUDO systemctl is-active --quiet pi-dav; then
  echo "Service status: ACTIVE (running)"
else
  echo "Warning: pi-dav is NOT active. Check: sudo journalctl -u pi-dav -n 30 --no-pager"
fi

if command -v curl &>/dev/null; then
  HTTP_CODE="$(curl -s -o /dev/null -w "%{http_code}" -X OPTIONS -u "$DAV_USER:$DAV_PASS" "http://127.0.0.1:$DAV_PORT/" || true)"
  echo "Local OPTIONS check: HTTP $HTTP_CODE"
fi

# 8. Export ready-to-use rclone config snippet
if command -v rclone &>/dev/null; then
  OBSCURED_PASS="$(rclone obscure "$DAV_PASS")"
else
  OBSCURED_PASS="RUN_rclone_obscure_ON_YOUR_PASSWORD"
fi

echo ""
echo "================================================================"
echo "  pi-dav is live!"
echo "  URL (IP):    http://$HOST_DISPLAY:$DAV_PORT/"
echo "  URL (mDNS):  http://$HOST_LOCAL:$DAV_PORT/"
echo "  Username:    $DAV_USER"
echo "  Password:    $DAV_PASS"
echo "  Shared dir:  $DAV_ROOT"
echo "================================================================"
echo ""
echo "--- Option A: One-line command on Windows / Linux / macOS ---"
echo "rclone config update pi-dav type webdav url http://$HOST_DISPLAY:$DAV_PORT/ vendor other user $DAV_USER pass \"$DAV_PASS\""
echo ""
echo "--- Option B: Paste into rclone.conf ---"
cat << EOF
[pi-dav]
type = webdav
url = http://$HOST_DISPLAY:$DAV_PORT/
vendor = other
user = $DAV_USER
pass = $OBSCURED_PASS

[pi-crypt]
type = crypt
remote = pi-dav:
filename_encryption = standard
directory_name_encryption = true
password = YOUR_EXISTING_OBSCURED_CRYPT_PASSWORD
password2 = YOUR_EXISTING_OBSCURED_CRYPT_SALT
EOF
echo ""
echo "Recommended rclone flags for large small-file uploads:"
echo "  rclone copy <src> pi-crypt:<dest> --transfers 2 --checkers 4 --timeout 2m --retries 5 -P"
