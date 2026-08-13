#!/bin/bash
# =============================================================================
# qscaler Release Build Script
# =============================================================================
# This script builds a static binary for Linux deployment.
# The binary can be deployed to any Linux server without requiring Rust/Cargo.
#
# Usage:
#   ./release.sh [--target TARGET] [--docker]
#
# Options:
#   --docker                    Build using Docker (no local Rust required)
#   --install-rust              Install Rust toolchain first
#   --target TARGET             Specify build target
#
# Targets:
#   x86_64-unknown-linux-musl   (default) - Static binary for x86_64 Linux
#   x86_64-unknown-linux-gnu    - Dynamic binary for x86_64 Linux
#   aarch64-unknown-linux-musl  - Static binary for ARM64 Linux
#
# Prerequisites (for local build):
#   - Rust toolchain (rustup)
#   - musl-tools (for static builds): sudo apt-get install musl-tools
# =============================================================================

set -e

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

TARGET="x86_64-unknown-linux-musl"
BINARY_NAME="qscaler"
USE_DOCKER=false
INSTALL_RUST=false

# Parse arguments
while [[ $# -gt 0 ]]; do
    case $1 in
        --docker)
            USE_DOCKER=true
            shift
            ;;
        --install-rust)
            INSTALL_RUST=true
            shift
            ;;
        --target)
            TARGET="$2"
            shift 2
            ;;
        *)
            TARGET="$1"
            shift
            ;;
    esac
done

echo -e "${GREEN}[INFO]${NC} Building qscaler for target: $TARGET"

# Function to install Rust
install_rust() {
    echo -e "${GREEN}[INFO]${NC} Installing Rust toolchain..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    source "$HOME/.cargo/env"
    echo -e "${GREEN}[INFO]${NC} Rust installed successfully"
}

# Function to build with Docker
build_with_docker() {
    echo -e "${GREEN}[INFO]${NC} Building with Docker..."
    
    if ! command -v docker &> /dev/null; then
        echo -e "${RED}[ERROR]${NC} Docker is not installed"
        echo "Install Docker: https://docs.docker.com/engine/install/"
        exit 1
    fi
    
    # Create a temporary Dockerfile
    cat > Dockerfile.build << 'DOCKERFILE'
FROM rust:1.75-alpine AS builder

RUN apk add --no-cache musl-dev

WORKDIR /app
COPY Cargo.toml Cargo.lock* ./
COPY src ./src

RUN cargo build --release

FROM scratch
COPY --from=builder /app/target/release/qscaler /qscaler
DOCKERFILE

    # Build the image
    docker build -f Dockerfile.build -t qscaler-builder .
    
    # Extract the binary
    docker create --name qscaler-extract qscaler-builder
    docker cp qscaler-extract:/qscaler ./qscaler
    docker rm qscaler-extract
    
    # Clean up
    rm -f Dockerfile.build
    docker rmi qscaler-builder 2>/dev/null || true
    
    echo -e "${GREEN}[SUCCESS]${NC} Build completed with Docker!"
    echo -e "  Binary: ./qscaler"
    return 0
}

# Function to build locally
build_local() {
    # Check if Rust is installed
    if ! command -v rustup &> /dev/null; then
        if [ "$INSTALL_RUST" = true ]; then
            install_rust
        else
            echo -e "${RED}[ERROR]${NC} Rust is not installed"
            echo ""
            echo "Options:"
            echo "  1. Install Rust automatically:"
            echo "     ./release.sh --install-rust"
            echo ""
            echo "  2. Install Rust manually:"
            echo "     curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
            echo "     source \$HOME/.cargo/env"
            echo "     ./release.sh"
            echo ""
            echo "  3. Build with Docker (no Rust required):"
            echo "     ./release.sh --docker"
            echo ""
            exit 1
        fi
    fi

    # Add target if not already installed
    echo -e "${GREEN}[INFO]${NC} Adding Rust target: $TARGET"
    rustup target add "$TARGET"

    # Install musl-tools if building for musl target
    if [[ "$TARGET" == *"musl"* ]]; then
        if ! command -v musl-gcc &> /dev/null; then
            echo -e "${YELLOW}[WARN]${NC} musl-tools not found. Installing..."
            if command -v apt-get &> /dev/null; then
                sudo apt-get update && sudo apt-get install -y musl-tools
            elif command -v yum &> /dev/null; then
                sudo yum install -y musl-gcc
            elif command -v apk &> /dev/null; then
                sudo apk add musl-dev
            else
                echo -e "${RED}[ERROR]${NC} Please install musl-tools manually"
                exit 1
            fi
        fi
    fi

    # Build release binary
    echo -e "${GREEN}[INFO]${NC} Building release binary..."
    cargo build --release --target "$TARGET"

    # Get binary path
    BINARY_PATH="./target/${TARGET}/release/${BINARY_NAME}"

    if [ -f "$BINARY_PATH" ]; then
        # Get binary size
        SIZE=$(du -h "$BINARY_PATH" | cut -f1)
        
        # Copy binary to project root
        cp "$BINARY_PATH" "./${BINARY_NAME}"
        
        echo ""
        echo -e "${GREEN}[SUCCESS]${NC} Build completed!"
        echo -e "  Binary: ./${BINARY_NAME}"
        echo -e "  Size:   $SIZE"
    else
        echo -e "${RED}[ERROR]${NC} Build failed. Binary not found at: $BINARY_PATH"
        exit 1
    fi
}

# Main logic
if [ "$USE_DOCKER" = true ]; then
    build_with_docker
else
    build_local
fi

echo ""
echo "To deploy, copy the binary and install.sh to your server:"
echo ""
echo "  scp ./qscaler install.sh user@server:/tmp/"
echo "  ssh user@server 'cd /tmp && sudo ./install.sh --queue-url \"YOUR_QUEUE_URL\" --config-path \"/etc/supervisor/conf.d/app.conf\" --health-check-url \"http://localhost/ping\" --publish-metrics'"
echo ""
