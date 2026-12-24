#!/bin/sh
# NeoMind Installation Script
# Usage: curl -fsSL https://raw.githubusercontent.com/camthink-ai/NeoMind/main/scripts/install.sh | sh
#
# Environment variables:
#   VERSION        - Specific version to install (default: latest)
#   INSTALL_DIR    - Installation directory (default: /usr/local/bin)
#   DATA_DIR       - Data directory (default: /var/lib/neomind)
#   WEB_DIR        - Frontend static files directory (default: /var/www/neomind)
#   NO_WEB        - Skip frontend installation, backend only (default: false)
#   NO_SERVICE     - Skip service installation (default: false)
#   WITH_LLM      - Install the llama.cpp runtime (neomind-llama-server) from
#                   official prebuilt binaries (default: true)
#   LLAMA_VERSION - llama.cpp release tag for the runtime (default: b13683 =
#                   official post-v1.2.0 binaries). Must stay in sync with
#                   LLAMA_CPP_VERSION in
#                   crates/neomind-core/src/builtin_llm/runtime.rs — enforced
#                   by scripts/check_llama_pin_sync.py in CI.
#   BUILTIN_MODEL - Pre-download a builtin model GGUF + manifest into DATA_DIR:
#                   sparkx2.6-1.7b (recommended) | sparkx2.6-4b | lfm3-1.7b |
#                   qwen3.5-4b | none (default: none — the in-app wizard offers
#                   the same curated choices)
#   USE_NGINX      - Configure nginx reverse proxy (default: false)
#   PORT           - Backend API port (default: 9375)

set -eu

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
BOLD='\033[1m'
NC='\033[0m'

# Configuration
REPO="camthink-ai/NeoMind"
VERSION="${VERSION:-}"
INSTALL_DIR="${INSTALL_DIR:-/usr/local/bin}"
DATA_DIR_EXPLICIT="${DATA_DIR:-}"
DATA_DIR="${DATA_DIR:-/var/lib/neomind}"
WEB_DIR="${WEB_DIR:-/var/www/neomind}"
NO_WEB="${NO_WEB:-false}"
NO_SERVICE="${NO_SERVICE:-false}"
USE_NGINX="${USE_NGINX:-false}"
PORT="${PORT:-9375}"
WITH_LLM_EXPLICIT="${WITH_LLM:-}"
WITH_LLM="${WITH_LLM:-true}"
LLAMA_VERSION="${LLAMA_VERSION:-b13683}"
BUILTIN_MODEL="${BUILTIN_MODEL:-none}"
HTTP_CLIENT=""
INIT_SYSTEM="none"
HAS_NEOMIND_USER="false"

status() { echo "${BLUE}[INFO]${NC} $*"; }
success() { echo "${GREEN}[OK]${NC} $*"; }
warning() { echo "${YELLOW}[WARN]${NC} $*"; }
error() { echo "${RED}[ERROR]${NC} $*" >&2; exit 1; }

cleanup() {
    if [ -n "${TEMP_DIR:-}" ] && [ -d "$TEMP_DIR" ]; then
        rm -rf "$TEMP_DIR"
    fi
}
trap cleanup EXIT

available() { command -v "$1" >/dev/null 2>&1; }

require() {
    local MISSING=''
    for TOOL in "$@"; do
        if ! available "$TOOL"; then
            MISSING="$MISSING $TOOL"
        fi
    done
    if [ -n "$MISSING" ]; then
        error "Missing required tools:$MISSING. Please install them first."
    fi
}

get_os() {
    OS=$(uname -s)
    case "$OS" in
        Darwin) OS="darwin" ;;
        Linux) OS="linux" ;;
        *) error "Unsupported OS: $OS" ;;
    esac
}

get_arch() {
    ARCH=$(uname -m)
    case "$ARCH" in
        x86_64|amd64) ARCH="amd64" ;;
        aarch64|arm64) ARCH="arm64" ;;
        *) error "Unsupported architecture: $ARCH" ;;
    esac
}

detect_http_client() {
    if available curl; then
        HTTP_CLIENT="curl"
    elif available wget; then
        HTTP_CLIENT="wget"
    else
        error "Missing required tools: curl or wget. Please install one first."
    fi
}

http_download() {
    local url="$1" dest="$2"
    if [ "$HTTP_CLIENT" = "curl" ]; then
        curl -fSL --progress-bar "$url" -o "$dest"
    else
        wget -O "$dest" "$url"
    fi
}

http_download_quiet() {
    local url="$1" dest="$2"
    if [ "$HTTP_CLIENT" = "curl" ]; then
        curl -fsSL "$url" -o "$dest"
    else
        wget -q -O "$dest" "$url"
    fi
}

http_get() {
    local url="$1"
    if [ "$HTTP_CLIENT" = "curl" ]; then
        curl -sfL "$url"
    else
        wget -qO- "$url"
    fi
}

install_bin() {
    local src="$1" dst="$2"
    if available install; then
        $SUDO install -m 755 "$src" "$dst"
    else
        local tmp_dst="${dst}.tmp.$$"
        $SUDO cp "$src" "$tmp_dst"
        $SUDO chmod 755 "$tmp_dst"
        $SUDO mv -f "$tmp_dst" "$dst"
    fi
}

detect_init_system() {
    if [ -d /run/systemd/system ] && available systemctl; then
        INIT_SYSTEM="systemd"
    elif [ -d /etc/init.d ]; then
        INIT_SYSTEM="sysvinit"
    else
        INIT_SYSTEM="none"
    fi
}

has_rknpu3() {
    if [ -e /dev/rknpu3 ]; then
        return 0
    fi
    for vfile in /sys/bus/pci/devices/*/vendor; do
        [ -f "$vfile" ] || continue
        local vendor device
        vendor=$(cat "$vfile" 2>/dev/null || true)
        device=$(cat "$(dirname "$vfile")/device" 2>/dev/null || true)
        if [ "$vendor" = "0x1d87" ] && [ "$device" = "0x182a" ]; then
            return 0
        fi
    done
    return 1
}

get_lan_ip() {
    local ip=""
    if available hostname; then
        ip=$(hostname -I 2>/dev/null | awk '{print $1}' || true)
    fi
    if [ -z "$ip" ] && available ip; then
        ip=$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="src") {print $(i+1); exit}}' || true)
    fi
    echo "$ip"
}

get_latest_version() {
    status "Fetching latest version..."
    # Primary: the HTML /releases/latest endpoint 302-redirects to
    # .../tag/vX.Y.Z. This is NOT the API, so it is immune to the 60 req/h
    # unauthenticated rate limit that breaks installs behind shared NAT
    # egress IPs (data centers, carrier/CGNAT, campus networks).
    if [ "$HTTP_CLIENT" = "curl" ]; then
        VERSION=$(curl -fsSI -o /dev/null -w '%{redirect_url}' \
                  https://github.com/${REPO}/releases/latest 2>/dev/null |
                  sed -nE 's#.*/tag/v([^/]+).*#\1#p' || true)
    else
        VERSION=$(wget --spider -S "https://github.com/${REPO}/releases/latest" 2>&1 |
                  tr -d '\r' |
                  sed -nE 's#^[[:space:]]*[Ll]ocation: .*/tag/v([^/[:space:]]+).*#\1#p' |
                  head -n1 || true)
    fi
    # Fallback: the API endpoint (may itself be rate-limited on shared IPs).
    if [ -z "$VERSION" ]; then
        VERSION=$(http_get "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null |
                  grep '"tag_name":' | sed -E 's/.*"v([^"]+)".*/\1/' || true)
    fi
    if [ -z "$VERSION" ]; then
        error "Failed to fetch latest version (GitHub API rate-limited on a shared IP?). Re-run with an explicit version, e.g.: VERSION=0.9.11 curl -fsSL https://raw.githubusercontent.com/camthink-ai/NeoMind/main/scripts/install.sh | sh"
    fi
}

detect_sudo() {
    if [ "$(id -u)" -ne 0 ]; then
        if available sudo; then
            SUDO="sudo"
        else
            error "This script requires root privileges. Please run with sudo or as root."
        fi
    else
        SUDO=""
    fi
}

install_linux() {
    detect_init_system
    status "Installing NeoMind on Linux (init: ${INIT_SYSTEM})..."

    # Create neomind user on systemd hosts when user management is available.
    if [ "$INIT_SYSTEM" = "systemd" ] && ! id -u neomind >/dev/null 2>&1; then
        status "Creating neomind user..."
        if available useradd; then
            $SUDO useradd -r -s /bin/false -d "$DATA_DIR" neomind 2>/dev/null || true
        elif available adduser; then
            $SUDO adduser -S -D -H -h "$DATA_DIR" neomind 2>/dev/null || true
        fi
    fi
    if id -u neomind >/dev/null 2>&1; then
        HAS_NEOMIND_USER="true"
    else
        HAS_NEOMIND_USER="false"
    fi

    # Create directories
    status "Creating directories..."
    $SUDO mkdir -p "$INSTALL_DIR"
    $SUDO mkdir -p "$DATA_DIR"
    if [ "$HAS_NEOMIND_USER" = "true" ]; then
        $SUDO chown -R neomind:neomind "$DATA_DIR"
    fi

    # Download and extract server binaries
    BINARY_FILE="neomind-server-linux-${ARCH}.tar.gz"
    DOWNLOAD_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${BINARY_FILE}"

    status "Downloading NeoMind server v${VERSION} for ${OS}/${ARCH}..."
    TEMP_DIR=$(mktemp -d)

    if ! http_download "$DOWNLOAD_URL" "$TEMP_DIR/neomind.tar.gz"; then
        error "Failed to download from $DOWNLOAD_URL"
    fi

    status "Extracting server..."
    tar xzf "$TEMP_DIR/neomind.tar.gz" -C "$TEMP_DIR"

    # Install binary
    status "Installing binary to $INSTALL_DIR..."
    install_bin "$TEMP_DIR/neomind" "$INSTALL_DIR/neomind"

    # Install extension runner if present
    if [ -f "$TEMP_DIR/neomind-extension-runner" ]; then
        install_bin "$TEMP_DIR/neomind-extension-runner" "$INSTALL_DIR/neomind-extension-runner"
        success "Extension runner installed"
    fi

    # Download and extract frontend
    if [ "$NO_WEB" = "true" ]; then
        status "Skipping frontend (NO_WEB=true). Backend-only deployment."
    else
        WEB_FILE="neomind-web.tar.gz"
        WEB_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${WEB_FILE}"

        status "Downloading frontend..."
        if http_download "$WEB_URL" "$TEMP_DIR/neomind-web.tar.gz" 2>/dev/null; then
            # Extract to a staging dir, then atomically swap into place. This
            # avoids accumulating stale hashed assets from previous versions
            # (Vite emits content-hashed filenames, so old files never get
            # overwritten and would pile up across upgrades).
            while [ "$WEB_DIR" != "/" ] && [ "${WEB_DIR%/}" != "$WEB_DIR" ]; do
                WEB_DIR="${WEB_DIR%/}"
            done
            WEB_NEW="${WEB_DIR}.new.$$"
            WEB_OLD="${WEB_DIR}.old.$$"
            $SUDO rm -rf "$WEB_NEW" "$WEB_OLD"
            $SUDO mkdir -p "$WEB_NEW"
            $SUDO tar xzf "$TEMP_DIR/neomind-web.tar.gz" -C "$WEB_NEW"
            if id www-data >/dev/null 2>&1; then
                $SUDO chown -R www-data:www-data "$WEB_NEW" 2>/dev/null || true
            elif [ "$HAS_NEOMIND_USER" = "true" ]; then
                $SUDO chown -R neomind:neomind "$WEB_NEW" 2>/dev/null || true
            fi
            if [ -d "$WEB_DIR" ]; then
                $SUDO mv "$WEB_DIR" "$WEB_OLD"
            fi
            $SUDO mv "$WEB_NEW" "$WEB_DIR"
            $SUDO rm -rf "$WEB_OLD"
            success "Frontend installed to $WEB_DIR"
        else
            warning "Frontend package not found. Web UI will show a placeholder page."
            warning "You can manually download it from the release page."
        fi
    fi

    # Stop existing service before upgrading
    if [ "$INIT_SYSTEM" = "systemd" ]; then
        if $SUDO systemctl is-active --quiet neomind 2>/dev/null; then
            status "Stopping existing NeoMind service..."
            $SUDO systemctl stop neomind || true
        fi
    elif [ "$INIT_SYSTEM" = "sysvinit" ] && [ -x /etc/init.d/S99neomind ]; then
        status "Stopping existing NeoMind service..."
        $SUDO /etc/init.d/S99neomind stop || true
    fi

    # Install service
    if [ "$NO_SERVICE" != "true" ]; then
        if [ "$USE_NGINX" = "true" ]; then
            BIND_HOST="127.0.0.1"
        else
            BIND_HOST="0.0.0.0"
        fi

        if [ "$INIT_SYSTEM" = "systemd" ]; then
            status "Installing systemd service..."
            $SUDO tee /etc/systemd/system/neomind.service >/dev/null <<EOF
[Unit]
Description=NeoMind Edge AI Platform
Documentation=https://github.com/camthink-ai/NeoMind
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=neomind
Group=neomind
WorkingDirectory=${DATA_DIR}
ExecStart=${INSTALL_DIR}/neomind serve --host ${BIND_HOST} --port ${PORT}
Restart=always
RestartSec=3
TimeoutStopSec=30

# Environment
Environment=RUST_LOG=info
Environment=NEOMIND_WEB_DIR=${WEB_DIR}
Environment=NEOMIND_API_BASE=http://localhost:${PORT}/api

# Security hardening
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=full
ProtectHome=read-only
ReadWritePaths=${DATA_DIR} -${WEB_DIR}

[Install]
WantedBy=multi-user.target
EOF
            $SUDO systemctl daemon-reload
            $SUDO systemctl enable neomind
            success "Systemd service installed"

            # Web-triggered upgrade helper: a root oneshot + a path unit that
            # starts it when the API writes ${DATA_DIR}/data/upgrade/apply.trigger.
            # The API's own unit sets NoNewPrivileges=true + ProtectSystem=full,
            # so it can neither write the install dir nor sudo — the path-unit
            # hand-off needs neither (inotify on a data-dir file it can write).
            # NOTE the /data nesting: the main unit sets NO NEOMIND_DATA_DIR, so
            # paths::data_dir() resolves cwd-relative "data" under its
            # WorkingDirectory=${DATA_DIR} — the apply unit must resolve the
            # same way (WorkingDirectory only, no env override), or the trigger
            # file and the staging dir land in different trees.
            status "Installing web-upgrade helper units..."
            $SUDO mkdir -p "${DATA_DIR}/data/upgrade"
            if [ "$HAS_NEOMIND_USER" = "true" ]; then
                $SUDO chown -R neomind:neomind "${DATA_DIR}/data"
            fi
            $SUDO tee /etc/systemd/system/neomind-upgrade-apply.service >/dev/null <<EOF
[Unit]
Description=NeoMind web-triggered upgrade apply helper
Documentation=https://github.com/camthink-ai/NeoMind

[Service]
Type=oneshot
User=root
# No sandboxing on purpose: this unit must write the install dir and swap
# the web dir, which the main service's ProtectSystem makes read-only.
WorkingDirectory=${DATA_DIR}
Environment=NEOMIND_WEB_DIR=${WEB_DIR}
ExecStart=${INSTALL_DIR}/neomind upgrade --apply-staged --yes
TimeoutStartSec=600
EOF
            $SUDO tee /etc/systemd/system/neomind-upgrade-apply.path >/dev/null <<EOF
[Unit]
Description=Watch for the NeoMind web-upgrade apply trigger

[Path]
PathExists=${DATA_DIR}/data/upgrade/apply.trigger
Unit=neomind-upgrade-apply.service

[Install]
WantedBy=multi-user.target
EOF
            $SUDO systemctl daemon-reload
            $SUDO systemctl enable --now neomind-upgrade-apply.path
            success "Web-upgrade helper installed (in-app upgrades enabled)"
        elif [ "$INIT_SYSTEM" = "sysvinit" ]; then
            status "Installing SysVinit/Buildroot service (/etc/init.d/S99neomind)..."
            $SUDO mkdir -p "${DATA_DIR}/data/logs"
            $SUDO tee /etc/init.d/S99neomind >/dev/null <<EOF
#!/bin/sh
# NeoMind SysVinit / Buildroot service script

NEOMIND_BIN="${INSTALL_DIR}/neomind"
DATA_DIR="${DATA_DIR}"
WEB_DIR="${WEB_DIR}"
BIND_HOST="${BIND_HOST}"
PORT="${PORT}"
EOF
            $SUDO tee -a /etc/init.d/S99neomind >/dev/null <<'EOF'
PIDFILE="/run/neomind.pid"
LOGFILE="${DATA_DIR}/data/logs/neomind.log"

export RUST_LOG="${RUST_LOG:-info}"
export NEOMIND_DATA_DIR="${DATA_DIR}/data"
export NEOMIND_WEB_DIR="${WEB_DIR}"
export NEOMIND_API_BASE="http://localhost:${PORT}/api"
export NEOMIND_UPGRADE_RESTART_CMD="/etc/init.d/S99neomind restart"

is_running() {
    [ -f "$PIDFILE" ] || return 1
    pid=$(cat "$PIDFILE" 2>/dev/null || true)
    [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null || return 1
    if [ -r "/proc/$pid/cmdline" ]; then
        tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -q "neomind" || return 1
    fi
    return 0
}

start() {
    if is_running; then
        echo "NeoMind is already running (pid $(cat "$PIDFILE"))"
        return 0
    fi
    mkdir -p "$(dirname "$LOGFILE")" "$(dirname "$PIDFILE")"
    rm -f "$PIDFILE"
    (
        cd "$DATA_DIR" || exit 1
        if command -v setsid >/dev/null 2>&1; then
            setsid /bin/sh -c 'echo $$ >"$1"; shift; exec "$@"' _ "$PIDFILE" \
                "$NEOMIND_BIN" serve --host "$BIND_HOST" --port "$PORT" \
                </dev/null >>"$LOGFILE" 2>&1 &
            i=0
            while [ "$i" -lt 20 ] && [ ! -s "$PIDFILE" ]; do
                sleep 0.1 2>/dev/null || sleep 1
                i=$((i + 1))
            done
        elif command -v nohup >/dev/null 2>&1; then
            nohup "$NEOMIND_BIN" serve --host "$BIND_HOST" --port "$PORT" </dev/null >>"$LOGFILE" 2>&1 &
            echo $! >"$PIDFILE"
        else
            "$NEOMIND_BIN" serve --host "$BIND_HOST" --port "$PORT" </dev/null >>"$LOGFILE" 2>&1 &
            echo $! >"$PIDFILE"
        fi
    )
    echo "Started NeoMind"
}

stop() {
    if ! is_running; then
        rm -f "$PIDFILE"
        echo "NeoMind is not running"
        return 0
    fi
    pid=$(cat "$PIDFILE" 2>/dev/null || true)
    if [ -n "$pid" ]; then
        kill -TERM "$pid" 2>/dev/null || true
        i=0
        while [ "$i" -lt 30 ] && kill -0 "$pid" 2>/dev/null; do
            sleep 1
            i=$((i + 1))
        done
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL "$pid" 2>/dev/null || true
        fi
    fi
    rm -f "$PIDFILE"
    echo "Stopped NeoMind"
}

case "${1:-}" in
    start)
        start
        ;;
    stop)
        stop
        ;;
    restart)
        stop
        start
        ;;
    status)
        if is_running; then
            echo "NeoMind is running (pid $(cat "$PIDFILE"))"
            exit 0
        else
            echo "NeoMind is stopped"
            exit 1
        fi
        ;;
    *)
        echo "Usage: $0 {start|stop|restart|status}"
        exit 1
        ;;
esac
EOF
            $SUDO chmod 755 /etc/init.d/S99neomind
            success "SysVinit/Buildroot service installed (/etc/init.d/S99neomind, in-app standalone upgrades enabled)"
        else
            warning "No systemd or /etc/init.d detected — skipping service installation."
        fi
    fi

    # Configure nginx (optional, for frontend-backend separation)
    if [ "$USE_NGINX" = "true" ]; then
        if available nginx; then
            # Debian-family nginx loads vhosts from sites-enabled (symlinked
            # from sites-available); RHEL-family (RHEL/Rocky/Alma/openEuler/
            # Kylin/UOS) only auto-loads /etc/nginx/conf.d/*.conf. Detect the
            # layout and place the server block where this distro's nginx
            # will actually load it.
            if [ -d /etc/nginx/sites-available ] && [ -d /etc/nginx/sites-enabled ]; then
                NGINX_SITE_CONF=/etc/nginx/sites-available/neomind
                NGINX_DEBIAN_LAYOUT=true
            else
                NGINX_SITE_CONF=/etc/nginx/conf.d/neomind.conf
                NGINX_DEBIAN_LAYOUT=false
            fi
            status "Configuring nginx (${NGINX_SITE_CONF})..."
            # Source-built nginx may have neither layout dir — create the one
            # we write into so tee doesn't abort the install (set -e).
            $SUDO mkdir -p "$(dirname "$NGINX_SITE_CONF")"
            $SUDO tee "$NGINX_SITE_CONF" >/dev/null <<'EOF'
server {
    listen 80;
    server_name _;

    # Frontend static files
    root WEB_DIR_PLACEHOLDER;
    index index.html;

    # Gzip compression
    gzip on;
    gzip_types text/plain text/css application/json application/javascript text/xml application/xml text/javascript image/svg+xml;
    gzip_min_length 256;

    # SPA routing - serve index.html for all non-file routes
    location / {
        try_files $uri $uri/ /index.html;
    }

    # API reverse proxy
    location /api/ {
        proxy_pass http://127.0.0.1:PORT_PLACEHOLDER/api/;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 86400;
        proxy_send_timeout 86400;
    }

    # WebSocket reverse proxy
    location ~ ^/api/.*/ws$ {
        proxy_pass http://127.0.0.1:PORT_PLACEHOLDER;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_read_timeout 86400;
    }

    # SSE reverse proxy
    location /api/events/ {
        proxy_pass http://127.0.0.1:PORT_PLACEHOLDER/api/events/;
        proxy_http_version 1.1;
        proxy_set_header Connection '';
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 86400;
    }

    # Static asset caching
    location /assets/ {
        expires 1y;
        add_header Cache-Control "public, immutable";
    }
}
EOF
            # Replace placeholders with actual values
            $SUDO sed -i "s|WEB_DIR_PLACEHOLDER|${WEB_DIR}|g" "$NGINX_SITE_CONF"
            $SUDO sed -i "s|PORT_PLACEHOLDER|${PORT}|g" "$NGINX_SITE_CONF"

            if [ "$NGINX_DEBIAN_LAYOUT" = "true" ]; then
                # Enable site
                if [ ! -L /etc/nginx/sites-enabled/neomind ]; then
                    $SUDO ln -sf /etc/nginx/sites-available/neomind /etc/nginx/sites-enabled/neomind
                fi

                # Remove default site if it exists and neomind is the only site
                if [ -L /etc/nginx/sites-enabled/default ]; then
                    $SUDO rm -f /etc/nginx/sites-enabled/default
                fi
            elif [ -f /etc/nginx/conf.d/default.conf ]; then
                # RHEL-family ships a default.conf server on :80 — move it
                # aside so it doesn't conflict with our server block.
                $SUDO mv /etc/nginx/conf.d/default.conf /etc/nginx/conf.d/default.conf.disabled 2>/dev/null || true
            fi

            # Test and reload nginx
            if $SUDO nginx -t 2>/dev/null; then
                if [ "$INIT_SYSTEM" = "systemd" ]; then
                    $SUDO systemctl reload nginx 2>/dev/null || $SUDO systemctl restart nginx 2>/dev/null || true
                else
                    $SUDO nginx -s reload 2>/dev/null || true
                fi
                success "Nginx configured and reloaded"
            else
                warning "Nginx config test failed. Please check ${NGINX_SITE_CONF}"
            fi
        else
            warning "nginx not found. Skipping nginx configuration."
            warning "The server will serve frontend directly on port ${PORT}."
        fi
    fi

    # Configure firewall
    status "Configuring firewall..."
    if available ufw; then
        if [ "$USE_NGINX" = "true" ]; then
            # Behind nginx: only expose port 80; backend stays bound to 127.0.0.1.
            if ! $SUDO ufw status 2>/dev/null | grep -q "^80/tcp"; then
                $SUDO ufw allow 80/tcp >/dev/null 2>&1 || true
            fi
            success "Firewall rules added (ufw: 80)"
        else
            if ! $SUDO ufw status 2>/dev/null | grep -q "^${PORT}/tcp"; then
                $SUDO ufw allow ${PORT}/tcp >/dev/null 2>&1 || true
            fi
            success "Firewall rules added (ufw: ${PORT})"
        fi
    elif available firewall-cmd; then
        if [ "$USE_NGINX" = "true" ]; then
            $SUDO firewall-cmd --permanent --add-service=http >/dev/null 2>&1 || true
            $SUDO firewall-cmd --reload >/dev/null 2>&1 || true
            success "Firewall rules added (firewalld: http)"
        else
            $SUDO firewall-cmd --permanent --add-port=${PORT}/tcp >/dev/null 2>&1 || true
            $SUDO firewall-cmd --reload >/dev/null 2>&1 || true
            success "Firewall rules added (firewalld: ${PORT})"
        fi
    else
        warning "No firewall tool found (ufw/firewalld)."
        if [ "$USE_NGINX" = "true" ]; then
            warning "Make sure port 80 is open for LAN access."
        else
            warning "Make sure port ${PORT} is open for LAN access."
        fi
    fi

    success "Installation complete!"
}

install_darwin() {
    status "Installing NeoMind on macOS..."

    # Default DATA_DIR to user-writable Application Support on macOS unless explicitly overridden.
    if [ -z "$DATA_DIR_EXPLICIT" ]; then
        DATA_DIR="${HOME}/Library/Application Support/NeoMind"
    fi

    # Create directories
    $SUDO mkdir -p "$INSTALL_DIR"
    mkdir -p "$DATA_DIR"

    # Download and extract
    BINARY_FILE="neomind-server-darwin-${ARCH}.tar.gz"
    DOWNLOAD_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${BINARY_FILE}"

    status "Downloading NeoMind v${VERSION} for ${OS}/${ARCH}..."
    TEMP_DIR=$(mktemp -d)

    if ! http_download "$DOWNLOAD_URL" "$TEMP_DIR/neomind.tar.gz"; then
        error "Failed to download from $DOWNLOAD_URL"
    fi

    status "Extracting..."
    tar xzf "$TEMP_DIR/neomind.tar.gz" -C "$TEMP_DIR"

    # Stop existing service before upgrading
    launchctl unload ~/Library/LaunchAgents/com.neomind.server.plist 2>/dev/null || true

    # Install binary
    status "Installing binary to $INSTALL_DIR..."
    install_bin "$TEMP_DIR/neomind" "$INSTALL_DIR/neomind"

    # Install extension runner if present
    if [ -f "$TEMP_DIR/neomind-extension-runner" ]; then
        install_bin "$TEMP_DIR/neomind-extension-runner" "$INSTALL_DIR/neomind-extension-runner"
        success "Extension runner installed"
    fi

    # Download frontend for macOS
    if [ "$NO_WEB" = "true" ]; then
        status "Skipping frontend (NO_WEB=true). Backend-only deployment."
    else
        WEB_FILE="neomind-web.tar.gz"
        WEB_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${WEB_FILE}"

        status "Downloading frontend..."
        if http_download "$WEB_URL" "$TEMP_DIR/neomind-web.tar.gz" 2>/dev/null; then
            $SUDO mkdir -p "$WEB_DIR"
            $SUDO tar xzf "$TEMP_DIR/neomind-web.tar.gz" -C "$WEB_DIR"
            success "Frontend installed to $WEB_DIR"
        else
            warning "Frontend package not found. Web UI will show a placeholder page."
            warning "You can manually download it from the release page."
        fi
    fi

    # Create launchd plist for macOS
    if [ "$NO_SERVICE" != "true" ]; then
        status "Installing launchd service..."
        PLIST_PATH="$HOME/Library/LaunchAgents/com.neomind.server.plist"
        mkdir -p "$(dirname "$PLIST_PATH")"

        cat > "$PLIST_PATH" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.neomind.server</string>
    <key>ProgramArguments</key>
    <array>
        <string>${INSTALL_DIR}/neomind</string>
        <string>serve</string>
        <string>--port</string>
        <string>${PORT}</string>
    </array>
    <key>WorkingDirectory</key>
    <string>${DATA_DIR}</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>EnvironmentVariables</key>
    <dict>
        <key>RUST_LOG</key>
        <string>info</string>
        <key>NEOMIND_WEB_DIR</key>
        <string>${WEB_DIR}</string>
        <key>NEOMIND_API_BASE</key>
        <string>http://localhost:${PORT}/api</string>
    </dict>
    <key>StandardOutPath</key>
    <string>${DATA_DIR}/neomind.log</string>
    <key>StandardErrorPath</key>
    <string>${DATA_DIR}/neomind.log</string>
</dict>
</plist>
EOF
        success "Launchd service installed"
    fi

    success "Installation complete!"
}

print_post_install() {
    echo ""
    echo "${BOLD}═══════════════════════════════════════════════════════════${NC}"
    echo "${BOLD}  NeoMind v${VERSION} installed successfully!${NC}"
    echo "${BOLD}═══════════════════════════════════════════════════════════${NC}"
    echo ""
    echo "Binary location: ${INSTALL_DIR}/neomind"
    echo "Data directory:  ${DATA_DIR}"
    if [ "$NO_WEB" != "true" ]; then
        echo "Frontend:        ${WEB_DIR}"
    else
        echo "Frontend:        skipped (backend-only)"
    fi
    echo ""

    if [ "$OS" = "linux" ]; then
        # Get LAN IP for display
        LAN_IP=$(get_lan_ip)

        if [ "$NO_SERVICE" != "true" ] && [ "$INIT_SYSTEM" = "systemd" ]; then
            echo "Restarting NeoMind service..."
            $SUDO systemctl restart neomind || true
            sleep 1

            # Check if service is running
            if $SUDO systemctl is-active --quiet neomind 2>/dev/null; then
                success "NeoMind service is running"
            else
                warning "NeoMind service may not have started. Check: sudo journalctl -u neomind"
            fi

            echo ""
            echo "Service commands:"
            echo "  Status:  sudo systemctl status neomind"
            echo "  Stop:    sudo systemctl stop neomind"
            echo "  Restart: sudo systemctl restart neomind"
            echo "  Logs:    sudo journalctl -u neomind -f"
            echo ""
            echo "Upgrades: Settings -> About -> Check for updates (web UI),"
            echo "          or: sudo neomind upgrade"
            echo ""
            echo "Access the application:"
            if [ "$USE_NGINX" = "true" ] && available nginx; then
                echo "  Web UI:  ${BOLD}http://${LAN_IP:-localhost}${NC} (nginx)"
                echo "  API:     http://${LAN_IP:-localhost}/api"
                echo "  Docs:    http://${LAN_IP:-localhost}/api/docs"
                echo "  Backend: http://127.0.0.1:${PORT} (loopback only)"
            else
                echo "  Web UI:  ${BOLD}http://${LAN_IP:-localhost}:${PORT}${NC}"
                echo "  API:     http://${LAN_IP:-localhost}:${PORT}/api"
                echo "  Docs:    http://${LAN_IP:-localhost}:${PORT}/api/docs"
            fi
        elif [ "$NO_SERVICE" != "true" ] && [ "$INIT_SYSTEM" = "sysvinit" ]; then
            echo "Restarting NeoMind service..."
            $SUDO /etc/init.d/S99neomind restart || true
            sleep 1

            if $SUDO /etc/init.d/S99neomind status >/dev/null 2>&1; then
                success "NeoMind service is running"
            else
                warning "NeoMind service may not have started. Check: ${DATA_DIR}/data/logs/neomind.log"
            fi

            echo ""
            echo "Service commands:"
            echo "  Status:  /etc/init.d/S99neomind status"
            echo "  Stop:    /etc/init.d/S99neomind stop"
            echo "  Restart: /etc/init.d/S99neomind restart"
            echo "  Logs:    tail -f ${DATA_DIR}/data/logs/neomind.log"
            echo ""
            echo "Upgrades: Settings -> About -> Check for updates (web UI),"
            echo "          or: neomind upgrade"
            echo ""
            echo "Access the application:"
            if [ "$USE_NGINX" = "true" ] && available nginx; then
                echo "  Web UI:  ${BOLD}http://${LAN_IP:-localhost}${NC} (nginx)"
                echo "  API:     http://${LAN_IP:-localhost}/api"
                echo "  Docs:    http://${LAN_IP:-localhost}/api/docs"
                echo "  Backend: http://127.0.0.1:${PORT} (loopback only)"
            else
                echo "  Web UI:  ${BOLD}http://${LAN_IP:-localhost}:${PORT}${NC}"
                echo "  API:     http://${LAN_IP:-localhost}:${PORT}/api"
                echo "  Docs:    http://${LAN_IP:-localhost}:${PORT}/api/docs"
            fi
        else
            echo "To start NeoMind:"
            echo "  NEOMIND_DATA_DIR=${DATA_DIR}/data NEOMIND_WEB_DIR=${WEB_DIR} ${INSTALL_DIR}/neomind serve --host 0.0.0.0 --port ${PORT}"
            echo ""
            echo "Access:  http://${LAN_IP:-localhost}:${PORT}/api"
        fi
    elif [ "$OS" = "darwin" ]; then
        if [ "$NO_SERVICE" != "true" ]; then
            echo "Restarting NeoMind service..."
            launchctl unload ~/Library/LaunchAgents/com.neomind.server.plist 2>/dev/null || true
            launchctl load ~/Library/LaunchAgents/com.neomind.server.plist 2>/dev/null || true

            echo ""
            echo "Service commands:"
            echo "  Stop:   launchctl unload ~/Library/LaunchAgents/com.neomind.server.plist"
            echo "  Start:  launchctl load ~/Library/LaunchAgents/com.neomind.server.plist"
            echo "  Logs:   tail -f \"${DATA_DIR}/neomind.log\""
        else
            echo "To start NeoMind:"
            echo "  ${INSTALL_DIR}/neomind serve"
        fi
        echo ""
        echo "Access the application:"
        echo "  Web UI:  http://localhost:${PORT}"
        echo "  API:     http://localhost:${PORT}/api"
        echo "  Docs:    http://localhost:${PORT}/api/docs"
    fi

    echo ""
    echo "Documentation: https://github.com/camthink-ai/NeoMind"
    echo ""
}

# llama.cpp prebuilt asset name for OS/ARCH (official ggml-org releases).
llama_asset() {
    case "$OS/$ARCH" in
        linux/x86_64|linux/amd64) echo "ubuntu-x64" ;;
        linux/aarch64|linux/arm64) echo "ubuntu-arm64" ;;
        darwin/arm64) echo "macos-arm64" ;;
        darwin/x86_64|darwin/amd64) echo "macos-x64" ;;
        *) return 1 ;;
    esac
}

# Optional: download the llama.cpp runtime (neomind-llama-server) from
# official prebuilt binaries so the built-in LLM works out of the box.
install_llm_runtime() {
    [ "$WITH_LLM" = "true" ] || return 0
    if [ "$OS" = "linux" ] && [ -z "$WITH_LLM_EXPLICIT" ] && has_rknpu3; then
        status "Rockchip RKNPU3 detected — skipping llama.cpp prebuilt (NeoMind manages neomind-rkllm-server automatically; set WITH_LLM=true to override)"
        return 0
    fi
    # The prebuilt binaries link OpenMP — on glibc Linux they need libgomp
    # (identical to the Docker runtime stage's libgomp1 fix). Missing → the
    # binary fails to exec with "libgomp.so.1: cannot open shared object".
    # Linux-only: darwin has no ldconfig/libgomp and the macos prebuilts
    # don't need this.
    if [ "$OS" = "linux" ] && ! ldconfig -p 2>/dev/null | grep -q 'libgomp.so.1'; then
        status "Installing libgomp (llama.cpp OpenMP dependency)..."
        if available apt-get; then
            $SUDO apt-get install -y -qq libgomp1 >/dev/null 2>&1 || \
                warning "Could not install libgomp1 — neomind-llama-server may fail to start"
        elif available dnf; then
            $SUDO dnf install -y -q libgomp >/dev/null 2>&1 || \
                warning "Could not install libgomp — neomind-llama-server may fail to start"
        elif available yum; then
            $SUDO yum install -y -q libgomp >/dev/null 2>&1 || \
                warning "Could not install libgomp — neomind-llama-server may fail to start"
        elif available zypper; then
            $SUDO zypper --non-interactive install libgomp1 >/dev/null 2>&1 || \
                warning "Could not install libgomp1 — neomind-llama-server may fail to start"
        else
            warning "No supported package manager found (apt/dnf/yum/zypper)."
            warning "Install libgomp manually or neomind-llama-server may fail to start."
        fi
    fi
    local asset url tmp bin
    if ! asset=$(llama_asset); then
        warning "No official llama.cpp prebuilt for ${OS}/${ARCH} — skipping LLM runtime (build from source via scripts/build-llama-server.sh)"
        return 0
    fi
    url="https://github.com/ggml-org/llama.cpp/releases/download/${LLAMA_VERSION}/llama-${LLAMA_VERSION}-bin-${asset}.tar.gz"
    status "Downloading llama.cpp runtime (${LLAMA_VERSION}, ${asset})..."
    tmp=$(mktemp -d)
    if http_download_quiet "$url" "$tmp/llama.tar.gz" && tar -xzf "$tmp/llama.tar.gz" -C "$tmp"; then
        bin=$(find "$tmp" -name llama-server -type f | head -n1)
        if [ -n "$bin" ]; then
            # The binary is a THIN WRAPPER that dlopens sibling libraries
            # (macOS libllama-server-impl.dylib, Linux libllama-server-impl.so,
            # Windows .dll) — installing only llama-server makes it fail to
            # exec. Copy the whole extraction tree (binary + libs together)
            # into INSTALL_DIR, then rename the binary.
            libdir=$(dirname "$bin")
            $SUDO cp -r "$libdir"/. "${INSTALL_DIR}/"
            if [ "$libdir" != "${INSTALL_DIR}" ]; then
                $SUDO mv "${INSTALL_DIR}/$(basename "$bin")" "${INSTALL_DIR}/neomind-llama-server"
            fi
            $SUDO chmod 0755 "${INSTALL_DIR}/neomind-llama-server"
            # Post-install exec check: the prebuilt needs libgomp1 + a modern
            # libstdc++ (GLIBCXX_3.4.32, gcc-13). On old bases it fails with a
            # cryptic loader error — surface the real requirement instead.
            if ! "${INSTALL_DIR}/neomind-llama-server" --version >/dev/null 2>&1; then
                warning "neomind-llama-server failed to exec after install."
                warning "The llama.cpp ${LLAMA_VERSION} prebuilt requires:"
                warning "  - libgomp1 (OpenMP)"
                warning "  - libstdc++ with GLIBCXX_3.4.32 (GCC 13 — e.g. Ubuntu 24.04+,"
                warning "    or on 22.04: add-apt-repository ppa:ubuntu-toolchain-r/test && apt-get install -y gcc-13)"
                warning "Fix the above, re-run with WITH_LLM=true, or build from source via scripts/build-llama-server.sh."
            else
                success "Installed neomind-llama-server (whole archive) -> ${INSTALL_DIR}/neomind-llama-server"
            fi
        else
            warning "llama-server not found in the release archive"
        fi
    else
        warning "Failed to download llama.cpp runtime from ${url}"
    fi
    rm -rf "$tmp"
}

# Optional: pre-download a builtin model GGUF + manifest into DATA_DIR.
# ids must match crates/neomind-core/src/builtin_llm/manifest.rs.
install_builtin_model() {
    [ "$BUILTIN_MODEL" = "none" ] && return 0
    local id="$BUILTIN_MODEL" repo file local sha quant dir mmproj_file="" mmproj_local="" mmproj_sha=""
    case "$id" in
        sparkx2.6-1.7b)
            repo="XHToken/Spark-X2.6-1.7B-GGUF"; file="Spark-X2.6-1.7B-Q4_K_M.gguf"
            local="sparkx2.6-1.7b-q4_k_m.gguf"
            sha="7abd9859c10924be3c583945456fa9b25d0569484876105a7b7376f7938fffb7"; quant="q4_k_m" ;;
        sparkx2.6-4b)
            repo="XHToken/Spark-X2.6-4B-GGUF"; file="Spark-X2.6-4B-Q4_K_M.gguf"
            local="sparkx2.6-4b-q4_k_m.gguf"
            sha="91cb2811aebb47ac916aa619d27d4cdd7f4143106b7917accb8ead4cd7f5cbd9"; quant="q4_k_m" ;;
        lfm3-1.7b)
            repo="LiquidAI/LFM3-1.7B-GGUF"; file="LFM3-1.7B-Q4_K_M.gguf"
            local="lfm3-1.7b-q4_k_m.gguf"
            sha="3793e1e6e2266919d6e015287221b41100175a98eddaba92e111aed3b05c93c4"; quant="q4_k_m" ;;
        qwen3.5-4b)
            repo="unsloth/Qwen3.5-4B-GGUF"; file="Qwen3.5-4B-Q4_K_M.gguf"
            local="qwen3.5-4b-q4_k_m.gguf"
            sha="00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4"; quant="q4_k_m"
            mmproj_file="mmproj-F16.gguf"; mmproj_local="qwen3.5-4b-mmproj-f16.gguf"
            mmproj_sha="cd88edcf8d031894960bb0c9c5b9b7e1fea6abee02b9f7ce925a00d12891f864" ;;
        *) error "Unknown BUILTIN_MODEL: ${id} (sparkx2.6-1.7b | sparkx2.6-4b | lfm3-1.7b | qwen3.5-4b | none)" ;;
    esac
    dir="${DATA_DIR}/data/models/${id}"
    model_sudo="$SUDO"
    if [ "$OS" = "darwin" ]; then
        model_sudo=""
    fi
    $model_sudo mkdir -p "$dir"
    status "Downloading builtin model ${id}..."
    if [ "$HTTP_CLIENT" = "curl" ]; then
        $model_sudo curl -fsSL -o "$dir/$local" "https://huggingface.co/$repo/resolve/main/$file" || {
            error "Failed to download ${id} from HuggingFace"
        }
    else
        $model_sudo wget -q -O "$dir/$local" "https://huggingface.co/$repo/resolve/main/$file" || {
            error "Failed to download ${id} from HuggingFace"
        }
    fi
    if [ -n "$sha" ]; then
        status "Verifying SHA-256 checksum for ${id}..."
        actual_sha=""
        if available sha256sum; then
            actual_sha=$(sha256sum "$dir/$local" | awk '{print $1}')
        elif available shasum; then
            actual_sha=$(shasum -a 256 "$dir/$local" | awk '{print $1}')
        else
            $model_sudo rm -f "$dir/$local"
            error "Neither sha256sum nor shasum is installed; cannot verify ${id}"
        fi
        if [ "$actual_sha" != "$sha" ]; then
            $model_sudo rm -f "$dir/$local"
            error "SHA-256 mismatch for ${id}: expected ${sha}, got ${actual_sha}"
        fi
        success "SHA-256 verified for ${id}"
    fi
    if [ -n "${mmproj_file:-}" ]; then
        status "Downloading vision projector (mmproj) for ${id}..."
        if [ "$HTTP_CLIENT" = "curl" ]; then
            $model_sudo curl -fsSL -o "$dir/$mmproj_local" "https://huggingface.co/$repo/resolve/main/$mmproj_file" || {
                error "Failed to download mmproj for ${id} from HuggingFace"
            }
        else
            $model_sudo wget -q -O "$dir/$mmproj_local" "https://huggingface.co/$repo/resolve/main/$mmproj_file" || {
                error "Failed to download mmproj for ${id} from HuggingFace"
            }
        fi
        status "Verifying mmproj SHA-256 checksum for ${id}..."
        actual_mm_sha=""
        if available sha256sum; then
            actual_mm_sha=$(sha256sum "$dir/$mmproj_local" | awk '{print $1}')
        elif available shasum; then
            actual_mm_sha=$(shasum -a 256 "$dir/$mmproj_local" | awk '{print $1}')
        else
            $model_sudo rm -f "$dir/$mmproj_local"
            error "Neither sha256sum nor shasum is installed; cannot verify ${id} mmproj"
        fi
        if [ "$actual_mm_sha" != "$mmproj_sha" ]; then
            $model_sudo rm -f "$dir/$mmproj_local"
            error "SHA-256 mismatch for ${id} mmproj: expected ${mmproj_sha}, got ${actual_mm_sha}"
        fi
        success "mmproj SHA-256 verified for ${id}"
        $model_sudo sh -c "printf '{\"id\":\"%s\",\"version\":\"1.0\",\"file_name\":\"%s\",\"sha256\":\"%s\",\"quant\":\"%s\",\"mmproj\":{\"file_name\":\"%s\",\"sha256\":\"%s\"}}' \"$id\" \"$local\" \"$sha\" \"$quant\" \"$mmproj_local\" \"$mmproj_sha\" > \"$dir/manifest.json\""
    else
        $model_sudo sh -c "printf '{\"id\":\"%s\",\"version\":\"1.0\",\"file_name\":\"%s\",\"sha256\":\"%s\",\"quant\":\"%s\"}' \"$id\" \"$local\" \"$sha\" \"$quant\" > \"$dir/manifest.json\""
    fi
    if [ "$OS" != "darwin" ]; then
        $SUDO chown -R neomind:neomind "${DATA_DIR}/data" 2>/dev/null || true
    fi
    success "Builtin model ${id} installed -> ${dir}"
}

main() {
    echo ""
    echo "${BOLD}╔═══════════════════════════════════════════════════════════╗${NC}"
    echo "${BOLD}║           NeoMind Edge AI Platform Installer             ║${NC}"
    echo "${BOLD}╚═══════════════════════════════════════════════════════════╝${NC}"
    echo ""

    # Check dependencies
    detect_http_client

    # Detect system
    get_os
    get_arch
    status "Detected: ${OS}/${ARCH}"

    # Get version
    if [ -z "$VERSION" ]; then
        get_latest_version
    fi
    # Normalize optional leading 'v'/'V' so both VERSION=1.5.3 and VERSION=v1.5.3 work.
    VERSION="${VERSION#v}"
    VERSION="${VERSION#V}"
    status "Installing version: ${VERSION}"

    # Detect sudo
    detect_sudo

    # Install
    case "$OS" in
        linux) install_linux ;;
        darwin) install_darwin ;;
    esac

    # Optional LLM runtime + model (closed-loop: the built-in model works
    # right after install; WITH_LLM=false / BUILTIN_MODEL=none opt out).
    install_llm_runtime
    install_builtin_model

    print_post_install
}

main "$@"
