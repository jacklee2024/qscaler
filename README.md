# Dynamic Process Scaler (qscaler)
This Rust program dynamically adjusts the number of processes managed by Supervisor based on CPU usage and the length of an AWS SQS queue. It also publishes a `QueueBacklog` metric to CloudWatch for ASG target tracking scaling.

## Features
- **SQS queue monitoring**: Monitor an SQS queue message count
- **CloudWatch metrics**: Publish `QueueBacklog` metric for ASG scaling
- **Per-instance dimension**: Track metrics per EC2 instance for debugging
- **Dynamic scaling**: Scale supervisor processes based on queue backlog

## Constants
- `MAX_CPU_USAGE`: The maximum CPU usage percentage allowed before scaling processes (75%).
- `TIME_INTERVAL`: The interval (in seconds) between each scaling check (60s).
- `DEFAULT_CLOUDWATCH_NAMESPACE`: Default CloudWatch namespace for metrics (`Custom/SQS`).
- `METRIC_NAME`: CloudWatch metric name (`QueueBacklog`).

## Functions

- `get_cpu_usage`: Asynchronously retrieves the current CPU usage percentage.
- `get_sqs_queue_length`: Asynchronously retrieves the approximate number of messages in the specified SQS queue.
- `publish_cloudwatch_metric`: Publishes `QueueBacklog` metric to CloudWatch with instance ID dimension.
- `update_supervisor_config`: Updates the Supervisor configuration file to set the number of processes and reloads the configuration.

## Main Function

The `main` function:
1. Parses command-line arguments for configuration.
2. Loads AWS configuration and creates SQS and CloudWatch clients.
3. Enters an infinite loop where it:
    - Retrieves the current CPU usage.
    - Retrieves the queue length.
    - Publishes the `QueueBacklog` metric to CloudWatch (if enabled).
    - If CPU usage is below the threshold, calculates the number of processes based on queue length.
    - Updates the Supervisor configuration if needed.
    - Sleeps for 60 seconds before repeating.

## Command-Line Arguments

| Argument | Short | Description |
|----------|-------|-------------|
| `--max_num_process` | `-x` | Maximum number of processes |
| `--min_num_process` | `-m` | Minimum number of processes |
| `--queue_url` | `-q` | SQS queue URL |
| `--scale_factor` | `-s` | Message count threshold per process |
| `--supervisor_config_path` | `-c` | Path to Supervisor config file |
| `--cloudwatch_namespace` | `-n` | CloudWatch namespace (default: `Custom/SQS`) |
| `--instance_id` | `-i` | EC2 instance ID (default: `EC2_INSTANCE_ID` env var or "unknown") |
| `--publish_metrics` | `-p` | Enable CloudWatch metric publishing (default: false) |

## Usage

### Basic Usage
```bash
cargo run -- \
  --max_num_process=10 \
  --min_num_process=1 \
  --queue_url=https://sqs.us-west-2.amazonaws.com/XXXXXX/my-queue \
  --scale_factor=100 \
  --supervisor_config_path=/etc/supervisor/conf.d/myapp.conf
```

### With CloudWatch Metrics
```bash
cargo run -- \
  --max_num_process=10 \
  --min_num_process=1 \
  --queue_url=https://sqs.us-west-2.amazonaws.com/XXXXXX/my-queue \
  --scale_factor=100 \
  --supervisor_config_path=/etc/supervisor/conf.d/myapp.conf \
  --publish_metrics \
  --cloudwatch_namespace="Custom/SQS" \
  --instance_id="i-1234567890abcdef0"
```

### Using Environment Variable for Instance ID
```bash
export EC2_INSTANCE_ID=$(curl -s http://169.254.169.254/latest/meta-data/instance-id)
cargo run -- \
  --max_num_process=10 \
  --min_num_process=1 \
  --queue_url=https://sqs.us-west-2.amazonaws.com/XXXXXX/my-queue \
  --scale_factor=100 \
  --supervisor_config_path=/etc/supervisor/conf.d/myapp.conf \
  --publish_metrics
```

## Create Test Messages
```bash
python3 ./test/send_batch_messages.py https://sqs.ca-central-1.amazonaws.com/XXXXXX/test.fifo 100 ca-central-1
```

## ASG Target Tracking Configuration

Use the `QueueBacklog` metric for ASG scaling:

| Setting | Recommended Value |
|---------|-------------------|
| Metric | `Custom/SQS:QueueBacklog` |
| Target Value | 100 messages per instance (adjust based on worker capacity) |
| Scale-in Cooldown | 60-120 seconds |
| Scale-out Cooldown | 60-120 seconds |

## IAM Permissions

Make sure the instance role has the following permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": [
        "sqs:GetQueueAttributes"
      ],
      "Resource": "arn:aws:sqs:*:*:*"
    },
    {
      "Effect": "Allow",
      "Action": [
        "cloudwatch:PutMetricData"
      ],
      "Resource": "*",
      "Condition": {
        "StringEquals": {
          "cloudwatch:namespace": "Custom/SQS"
        }
      }
    }
  ]
}
```

## Benefits

- **No Lambda needed**: Metrics published directly from EC2 instances
- **Simple**: Single queue monitoring with CloudWatch integration
- **Per-instance metrics**: Easy debugging with instance ID dimension
- **ASG integration**: Use CloudWatch metrics for target tracking scaling

## Building and Deployment

### Build Release Binary

Build a static binary that can be deployed to any Linux server without requiring Rust:

```bash
./release.sh
```

This creates a static binary at `./qscaler` that can be copied to any Linux server.

### Install as a Systemd Service

1. **Copy files to target server:**
```bash
scp qscaler install.sh user@server:/tmp/
```

2. **Run the installer on the target server:**
```bash
ssh user@server
cd /tmp
sudo ./install.sh \
  --queue-url "https://sqs.us-west-2.amazonaws.com/123456789/my-queue" \
  --config-path "/etc/supervisor/conf.d/myapp.conf" \
  --min-procs 1 \
  --max-procs 10 \
  --scale-factor 100 \
  --publish-metrics
```

### Install Script Options

| Option | Description |
|--------|-------------|
| `--queue-url URL` | SQS queue URL (required) |
| `--config-path PATH` | Supervisor config path (required) |
| `--min-procs NUM` | Minimum processes (default: 1) |
| `--max-procs NUM` | Maximum processes (default: 10) |
| `--scale-factor NUM` | Scale factor (default: 100) |
| `--publish-metrics` | Enable CloudWatch metrics |
| `--cloudwatch-namespace NS` | CloudWatch namespace (default: Custom/SQS) |
| `--instance-id ID` | EC2 instance ID (auto-detected) |
| `--uninstall` | Uninstall qscaler service |

### Service Management

After installation, use these commands to manage the service:

```bash
# Check status
sudo systemctl status qscaler

# View logs
sudo journalctl -u qscaler -f

# Restart service
sudo systemctl restart qscaler

# Stop service
sudo systemctl stop qscaler

# Edit configuration
sudo nano /etc/qscaler/qscaler.conf
sudo systemctl restart qscaler

# Uninstall
sudo ./install.sh --uninstall
```

### Configuration File

The installer creates a configuration file at `/etc/qscaler/qscaler.conf`:

```bash
# qscaler Configuration
QUEUE_URL="https://sqs.us-west-2.amazonaws.com/123456789/my-queue"
SUPERVISOR_CONFIG_PATH="/etc/supervisor/conf.d/myapp.conf"
MIN_PROCS=1
MAX_PROCS=10
SCALE_FACTOR=100
PUBLISH_METRICS=true
CLOUDWATCH_NAMESPACE="Custom/SQS"
INSTANCE_ID="i-1234567890abcdef0"
```

Edit this file and restart the service to apply changes.

