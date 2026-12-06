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
#   LLAMA_VERSION - llama.cpp release tag for the runtime (default: b12977 =
#                   official v1.1.1 binaries). Must stay in sync with
#                   LLAMA_CPP_VERSION in
#                   crates/neomind-core/src/builtin_llm/runtime.rs — enforced
#                   by scripts/check_llama_pin_sync.py in CI.
#   BUILTIN_MODEL - Pre-download a builtin model GGUF + manifest into DATA_DIR:
#                   sparkx2.6-1.7b (recommended) | lfm25-2.6b | qwen3.5-4b |
#                   gemma4-e2b | none (default: none — the in-app wizard
#                   offers the same choices)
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
WITH_LLM="${WITH_LLM:-true}"
LLAMA_VERSION="${LLAMA_VERSION:-b12977}"
BUILTIN_MODEL="${BUILTIN_MODEL:-none}"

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

get_latest_version() {
    status "Fetching latest version..."
    # Primary: the HTML /releases/latest endpoint 302-redirects to
    # .../tag/vX.Y.Z. This is NOT the API, so it is immune to the 60 req/h
    # unauthenticated rate limit that breaks installs behind shared NAT
    # egress IPs (data centers, carrier/CGNAT, campus networks).
    VERSION=$(curl -fsSI -o /dev/null -w '%{redirect_url}' \
              https://github.com/${REPO}/releases/latest 2>/dev/null |
              sed -nE 's#.*/tag/v([^/]+).*#\1#p')
    # Fallback: the API endpoint (may itself be rate-limited on shared IPs).
    if [ -z "$VERSION" ]; then
        VERSION=$(curl -sfL https://api.github.com/repos/${REPO}/releases/latest 2>/dev/null |
                  grep '"tag_name":' | sed -E 's/.*"v([^"]+)".*/\1/')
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
    status "Installing NeoMind on Linux..."

    # Create user if not exists
    if ! id -u neomind >/dev/null 2>&1; then
        status "Creating neomind user..."
        $SUDO useradd -r -s /bin/false -d "$DATA_DIR" neomind 2>/dev/null || true
    fi

    # Create directories
    status "Creating directories..."
    $SUDO mkdir -p "$INSTALL_DIR"
    $SUDO mkdir -p "$DATA_DIR"
    $SUDO chown -R neomind:neomind "$DATA_DIR"

    # Download and extract server binaries
    BINARY_FILE="neomind-server-linux-${ARCH}.tar.gz"
    DOWNLOAD_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${BINARY_FILE}"

    status "Downloading NeoMind server v${VERSION} for ${OS}/${ARCH}..."
    TEMP_DIR=$(mktemp -d)

    if ! curl -fSL --progress-bar "$DOWNLOAD_URL" -o "$TEMP_DIR/neomind.tar.gz"; then
        error "Failed to download from $DOWNLOAD_URL"
    fi

    status "Extracting server..."
    tar xzf "$TEMP_DIR/neomind.tar.gz" -C "$TEMP_DIR"

    # Install binary
    status "Installing binary to $INSTALL_DIR..."
    $SUDO install -m 755 "$TEMP_DIR/neomind" "$INSTALL_DIR/neomind"

    # Install extension runner if present
    if [ -f "$TEMP_DIR/neomind-extension-runner" ]; then
        $SUDO install -m 755 "$TEMP_DIR/neomind-extension-runner" "$INSTALL_DIR/neomind-extension-runner"
        success "Extension runner installed"
    fi

    # Download and extract frontend
    if [ "$NO_WEB" = "true" ]; then
        status "Skipping frontend (NO_WEB=true). Backend-only deployment."
    else
        WEB_FILE="neomind-web.tar.gz"
    WEB_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${WEB_FILE}"

    status "Downloading frontend..."
    if curl -fSL --progress-bar "$WEB_URL" -o "$TEMP_DIR/neomind-web.tar.gz" 2>/dev/null; then
        # Extract to a staging dir, then atomically swap into place. This
        # avoids accumulating stale hashed assets from previous versions
        # (Vite emits content-hashed filenames, so old files never get
        # overwritten and would pile up across upgrades).
        WEB_NEW="${WEB_DIR}.new.$$"
        WEB_OLD="${WEB_DIR}.old.$$"
        $SUDO rm -rf "$WEB_NEW" "$WEB_OLD"
        $SUDO mkdir -p "$WEB_NEW"
        $SUDO tar xzf "$TEMP_DIR/neomind-web.tar.gz" -C "$WEB_NEW"
        $SUDO chown -R www-data:www-data "$WEB_NEW" 2>/dev/null || \
            $SUDO chown -R neomind:neomind "$WEB_NEW"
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
    if $SUDO systemctl is-active --quiet neomind 2>/dev/null; then
        status "Stopping existing NeoMind service..."
        $SUDO systemctl stop neomind || true
    fi

    # Install systemd service
    if [ "$NO_SERVICE" != "true" ]; then
        status "Installing systemd service..."
        if [ "$USE_NGINX" = "true" ]; then
            BIND_HOST="127.0.0.1"
        else
            BIND_HOST="0.0.0.0"
        fi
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
        $SUDO chown -R neomind:neomind "${DATA_DIR}/data"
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
                $SUDO systemctl reload nginx 2>/dev/null || $SUDO systemctl restart nginx 2>/dev/null || true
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

    if ! curl -fSL --progress-bar "$DOWNLOAD_URL" -o "$TEMP_DIR/neomind.tar.gz"; then
        error "Failed to download from $DOWNLOAD_URL"
    fi

    status "Extracting..."
    tar xzf "$TEMP_DIR/neomind.tar.gz" -C "$TEMP_DIR"

    # Stop existing service before upgrading
    launchctl unload ~/Library/LaunchAgents/com.neomind.server.plist 2>/dev/null || true

    # Install binary
    status "Installing binary to $INSTALL_DIR..."
    $SUDO install -m 755 "$TEMP_DIR/neomind" "$INSTALL_DIR/neomind"

    # Install extension runner if present
    if [ -f "$TEMP_DIR/neomind-extension-runner" ]; then
        $SUDO install -m 755 "$TEMP_DIR/neomind-extension-runner" "$INSTALL_DIR/neomind-extension-runner"
        success "Extension runner installed"
    fi

    # Download frontend for macOS
    if [ "$NO_WEB" = "true" ]; then
        status "Skipping frontend (NO_WEB=true). Backend-only deployment."
    else
        WEB_FILE="neomind-web.tar.gz"
        WEB_URL="https://github.com/${REPO}/releases/download/v${VERSION}/${WEB_FILE}"

        status "Downloading frontend..."
        if curl -fSL --progress-bar "$WEB_URL" -o "$TEMP_DIR/neomind-web.tar.gz" 2>/dev/null; then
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
        LAN_IP=$(hostname -I 2>/dev/null | awk '{print $1}')

        if [ "$NO_SERVICE" != "true" ]; then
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
        else
            echo "To start NeoMind:"
            echo "  ${INSTALL_DIR}/neomind serve"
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
    if curl -fsSL "$url" -o "$tmp/llama.tar.gz" && tar -xzf "$tmp/llama.tar.gz" -C "$tmp"; then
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
    local id="$BUILTIN_MODEL" repo file local sha quant dir
    case "$id" in
        sparkx2.6-1.7b)
            repo="XHToken/Spark-X2.6-1.7B-GGUF"; file="Spark-X2.6-1.7B-Q4_K_M.gguf"
            local="sparkx2.6-1.7b-q4_k_m.gguf"
            sha="7abd9859c10924be3c583945456fa9b25d0569484876105a7b7376f7938fffb7"; quant="q4_k_m" ;;
        lfm25-2.6b)
            repo="LiquidAI/LFM2.5-2.6B-GGUF"; file="LFM2.5-2.6B-QAD-Q4_0.gguf"
            local="lfm25-2.6b-qad_q4_0.gguf"
            sha="a247afd6414918eac8e520a9e6137dc271235461ecbe1180462221d5b8d40b03"; quant="qad_q4_0" ;;
        qwen3.5-4b)
            repo="unsloth/Qwen3.5-4B-GGUF"; file="Qwen3.5-4B-Q4_K_M.gguf"
            local="qwen3.5-4b-q4_k_m.gguf"
            sha="00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4"; quant="q4_k_m" ;;
        gemma4-e2b)
            repo="google/gemma-4-E2B-it-qat-q4_0-gguf"; file="gemma-4-E2B_q4_0-it.gguf"
            local="gemma-4-E2B_q4_0-it.qat.gguf"
            sha="fa401b55b07ee70a54c6dae3903c783a6e65064312529ea57175cb5f8dec6634"; quant="qat_q4_0" ;;
        *) error "Unknown BUILTIN_MODEL: ${id} (sparkx2.6-1.7b | lfm25-2.6b | qwen3.5-4b | gemma4-e2b | none)" ;;
    esac
    dir="${DATA_DIR}/data/models/${id}"
    model_sudo="$SUDO"
    if [ "$OS" = "darwin" ]; then
        model_sudo=""
    fi
    $model_sudo mkdir -p "$dir"
    status "Downloading builtin model ${id}..."
    $model_sudo curl -fsSL -o "$dir/$local" "https://huggingface.co/$repo/resolve/main/$file" || {
        error "Failed to download ${id} from HuggingFace"
    }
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
    $model_sudo sh -c "printf '{\"id\":\"%s\",\"version\":\"1.0\",\"file_name\":\"%s\",\"sha256\":\"%s\",\"quant\":\"%s\"}' \"$id\" \"$local\" \"$sha\" \"$quant\" > \"$dir/manifest.json\""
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
    require curl

    # Detect system
    get_os
    get_arch
    status "Detected: ${OS}/${ARCH}"

    # Get version
    if [ -z "$VERSION" ]; then
        get_latest_version
    fi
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
