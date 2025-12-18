#!/bin/bash
# =============================================================================
# qscaler Installation Script
# =============================================================================
# This script installs qscaler as a systemd service on Linux servers.
# 
# Usage:
#   sudo ./install.sh [OPTIONS]
#
# Options:
#   --queue-url URL           SQS queue URL (required)
#   --config-path PATH        Supervisor config path (required)
#   --min-procs NUM           Minimum number of processes (default: 1)
#   --max-procs NUM           Maximum number of processes (default: 10)
#   --scale-factor NUM        Scale factor (default: 100)
#   --publish-metrics         Enable CloudWatch metrics publishing
#   --cloudwatch-namespace NS CloudWatch namespace (default: Custom/SQS)
#   --instance-id ID          EC2 instance ID (auto-detected if not provided)
#   --health-check-url URL    HTTP endpoint for health check (e.g., http://localhost/ping)
#   --health-failure-threshold NUM  Consecutive failures before action (default: 3)
#   --terminate-on-failure    Terminate instance on health check failure
#   --uninstall               Uninstall qscaler service
#   --help                    Show this help message
#
# Example:
#   sudo ./install.sh \
#     --queue-url "https://sqs.us-west-2.amazonaws.com/123456789/my-queue" \
#     --config-path "/etc/supervisor/conf.d/myapp.conf" \
#     --min-procs 1 \
#     --max-procs 10 \
#     --scale-factor 100 \
#     --publish-metrics \
#     --health-check-url "http://localhost/ping"
# =============================================================================

set -e

# Default values
INSTALL_DIR="/usr/local/bin"
SERVICE_NAME="qscaler"
CONFIG_DIR="/etc/qscaler"
BINARY_NAME="qscaler"

# Default configuration values
MIN_PROCS=1
MAX_PROCS=10
SCALE_FACTOR=100
QUEUE_URL=""
SUPERVISOR_CONFIG_PATH=""
PUBLISH_METRICS=false
CLOUDWATCH_NAMESPACE="Custom/SQS"
INSTANCE_ID=""
HEALTH_CHECK_URL=""
HEALTH_FAILURE_THRESHOLD=3
TERMINATE_ON_FAILURE=false

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m' # No Color

# Functions
print_info() {
    echo -e "${GREEN}[INFO]${NC} $1"
}

print_warn() {
    echo -e "${YELLOW}[WARN]${NC} $1"
}

print_error() {
    echo -e "${RED}[ERROR]${NC} $1"
}

show_help() {
    head -30 "$0" | tail -28
    exit 0
}

check_root() {
    if [ "$EUID" -ne 0 ]; then
        print_error "Please run as root (use sudo)"
        exit 1
    fi
}

get_instance_id() {
    # Try to get EC2 instance ID from metadata service
    if [ -z "$INSTANCE_ID" ]; then
        INSTANCE_ID=$(curl -s --connect-timeout 2 http://169.254.169.254/latest/meta-data/instance-id 2>/dev/null || echo "")
        if [ -z "$INSTANCE_ID" ]; then
            INSTANCE_ID=$(hostname)
            print_warn "Could not detect EC2 instance ID, using hostname: $INSTANCE_ID"
        else
            print_info "Detected EC2 instance ID: $INSTANCE_ID"
        fi
    fi
}

uninstall() {
    print_info "Uninstalling qscaler..."
    
    # Stop and disable service
    if systemctl is-active --quiet $SERVICE_NAME 2>/dev/null; then
        print_info "Stopping $SERVICE_NAME service..."
        systemctl stop $SERVICE_NAME
    fi
    
    if systemctl is-enabled --quiet $SERVICE_NAME 2>/dev/null; then
        print_info "Disabling $SERVICE_NAME service..."
        systemctl disable $SERVICE_NAME
    fi
    
    # Remove files
    [ -f "/etc/systemd/system/${SERVICE_NAME}.service" ] && rm -f "/etc/systemd/system/${SERVICE_NAME}.service"
    [ -f "${INSTALL_DIR}/${BINARY_NAME}" ] && rm -f "${INSTALL_DIR}/${BINARY_NAME}"
    [ -d "$CONFIG_DIR" ] && rm -rf "$CONFIG_DIR"
    
    # Reload systemd
    systemctl daemon-reload
    
    print_info "qscaler has been uninstalled successfully"
    exit 0
}

install_binary() {
    print_info "Installing qscaler binary..."
    
    # Check if binary exists in current directory or target directory
    BINARY_SOURCE=""
    if [ -f "./target/x86_64-unknown-linux-musl/release/qscaler" ]; then
        BINARY_SOURCE="./target/x86_64-unknown-linux-musl/release/qscaler"
    elif [ -f "./target/release/qscaler" ]; then
        BINARY_SOURCE="./target/release/qscaler"
    elif [ -f "./qscaler" ]; then
        BINARY_SOURCE="./qscaler"
    else
        print_error "qscaler binary not found. Please build it first with: ./release.sh"
        print_error "Or place the binary in the current directory"
        exit 1
    fi
    
    print_info "Found binary at: $BINARY_SOURCE"
    cp "$BINARY_SOURCE" "${INSTALL_DIR}/${BINARY_NAME}"
    chmod +x "${INSTALL_DIR}/${BINARY_NAME}"
    print_info "Binary installed to ${INSTALL_DIR}/${BINARY_NAME}"
}

create_config() {
    print_info "Creating configuration..."
    
    mkdir -p "$CONFIG_DIR"
    
    cat > "${CONFIG_DIR}/qscaler.conf" << EOF
# qscaler Configuration
# Generated on $(date)

# SQS Queue URL
QUEUE_URL="${QUEUE_URL}"

# Supervisor configuration path
SUPERVISOR_CONFIG_PATH="${SUPERVISOR_CONFIG_PATH}"

# Scaling parameters
MIN_PROCS=${MIN_PROCS}
MAX_PROCS=${MAX_PROCS}
SCALE_FACTOR=${SCALE_FACTOR}

# CloudWatch settings
PUBLISH_METRICS=${PUBLISH_METRICS}
CLOUDWATCH_NAMESPACE="${CLOUDWATCH_NAMESPACE}"
INSTANCE_ID="${INSTANCE_ID}"

# Health check settings
HEALTH_CHECK_URL="${HEALTH_CHECK_URL}"
HEALTH_FAILURE_THRESHOLD=${HEALTH_FAILURE_THRESHOLD}
TERMINATE_ON_FAILURE=${TERMINATE_ON_FAILURE}
EOF

    chmod 600 "${CONFIG_DIR}/qscaler.conf"
    print_info "Configuration saved to ${CONFIG_DIR}/qscaler.conf"
}

create_systemd_service() {
    print_info "Creating systemd service..."
    
    cat > "/etc/systemd/system/${SERVICE_NAME}.service" << 'EOF'
[Unit]
Description=qscaler - Dynamic Process Scaler for SQS
Documentation=https://github.com/jacklee2024/qscaler
After=network.target supervisor.service
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=/etc/qscaler/qscaler.conf
ExecStart=/bin/bash -c '/usr/local/bin/qscaler \
  --queue_url "${QUEUE_URL}" \
  --supervisor_config_path "${SUPERVISOR_CONFIG_PATH}" \
  --min_num_process ${MIN_PROCS} \
  --max_num_process ${MAX_PROCS} \
  --scale_factor ${SCALE_FACTOR} \
  $([ "${PUBLISH_METRICS}" = "true" ] && echo "--publish_metrics --cloudwatch_namespace \"${CLOUDWATCH_NAMESPACE}\" --instance_id \"${INSTANCE_ID}\"") \
  $([ -n "${HEALTH_CHECK_URL}" ] && echo "--health_check_url \"${HEALTH_CHECK_URL}\" --health_check_failure_threshold ${HEALTH_FAILURE_THRESHOLD}") \
  $([ "${TERMINATE_ON_FAILURE}" = "true" ] && echo "--terminate_on_health_failure")'
Restart=always
RestartSec=10
StandardOutput=journal
StandardError=journal
SyslogIdentifier=qscaler

# Security hardening
NoNewPrivileges=false
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/etc/supervisor/conf.d

[Install]
WantedBy=multi-user.target
EOF

    print_info "Systemd service created at /etc/systemd/system/${SERVICE_NAME}.service"
}

enable_and_start_service() {
    print_info "Enabling and starting qscaler service..."
    
    systemctl daemon-reload
    systemctl enable $SERVICE_NAME
    systemctl start $SERVICE_NAME
    
    # Wait a moment and check status
    sleep 2
    if systemctl is-active --quiet $SERVICE_NAME; then
        print_info "qscaler service is running"
    else
        print_error "qscaler service failed to start. Check logs with: journalctl -u qscaler -f"
        exit 1
    fi
}

# Parse command line arguments
while [[ $# -gt 0 ]]; do
    case $1 in
        --queue-url)
            QUEUE_URL="$2"
            shift 2
            ;;
        --config-path)
            SUPERVISOR_CONFIG_PATH="$2"
            shift 2
            ;;
        --min-procs)
            MIN_PROCS="$2"
            shift 2
            ;;
        --max-procs)
            MAX_PROCS="$2"
            shift 2
            ;;
        --scale-factor)
            SCALE_FACTOR="$2"
            shift 2
            ;;
        --publish-metrics)
            PUBLISH_METRICS=true
            shift
            ;;
        --cloudwatch-namespace)
            CLOUDWATCH_NAMESPACE="$2"
            shift 2
            ;;
        --instance-id)
            INSTANCE_ID="$2"
            shift 2
            ;;
        --health-check-url)
            HEALTH_CHECK_URL="$2"
            shift 2
            ;;
        --health-failure-threshold)
            HEALTH_FAILURE_THRESHOLD="$2"
            shift 2
            ;;
        --terminate-on-failure)
            TERMINATE_ON_FAILURE=true
            shift
            ;;
        --uninstall)
            check_root
            uninstall
            ;;
        --help|-h)
            show_help
            ;;
        *)
            print_error "Unknown option: $1"
            show_help
            ;;
    esac
done

# Main installation flow
check_root

# Validate required parameters
if [ -z "$QUEUE_URL" ]; then
    print_error "Queue URL is required. Use --queue-url"
    exit 1
fi

if [ -z "$SUPERVISOR_CONFIG_PATH" ]; then
    print_error "Supervisor config path is required. Use --config-path"
    exit 1
fi

# Get instance ID if not provided and metrics are enabled
if [ "$PUBLISH_METRICS" = true ] || [ -n "$HEALTH_CHECK_URL" ]; then
    get_instance_id
fi

# Run installation steps
print_info "Installing qscaler..."
echo ""
print_info "Configuration:"
echo "  Queue URL:            $QUEUE_URL"
echo "  Supervisor Config:    $SUPERVISOR_CONFIG_PATH"
echo "  Min Processes:        $MIN_PROCS"
echo "  Max Processes:        $MAX_PROCS"
echo "  Scale Factor:         $SCALE_FACTOR"
echo "  Publish Metrics:      $PUBLISH_METRICS"
if [ "$PUBLISH_METRICS" = true ]; then
    echo "  CloudWatch Namespace: $CLOUDWATCH_NAMESPACE"
    echo "  Instance ID:          $INSTANCE_ID"
fi
if [ -n "$HEALTH_CHECK_URL" ]; then
    echo "  Health Check URL:     $HEALTH_CHECK_URL"
    echo "  Failure Threshold:    $HEALTH_FAILURE_THRESHOLD"
    echo "  Terminate on Failure: $TERMINATE_ON_FAILURE"
fi
echo ""

install_binary
create_config
create_systemd_service
enable_and_start_service

echo ""
print_info "============================================"
print_info "qscaler installation completed successfully!"
print_info "============================================"
echo ""
echo "Useful commands:"
echo "  Check status:    sudo systemctl status qscaler"
echo "  View logs:       sudo journalctl -u qscaler -f"
echo "  Restart:         sudo systemctl restart qscaler"
echo "  Stop:            sudo systemctl stop qscaler"
echo "  Edit config:     sudo nano ${CONFIG_DIR}/qscaler.conf"
echo "  Uninstall:       sudo ./install.sh --uninstall"
echo ""
