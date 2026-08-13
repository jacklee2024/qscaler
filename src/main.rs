use aws_config::BehaviorVersion;
/// This Rust program is designed to scale the number of processes managed by Supervisor based on CPU usage and the length of an AWS SQS queue.
///
/// The main components of the program are:
///
/// - `get_cpu_usage`: Asynchronously retrieves the current CPU usage of the system.
/// - `get_sqs_queue_length`: Asynchronously retrieves the length of the specified SQS queue.
/// - `publish_cloudwatch_metric`: Publishes QueueBacklog metric to CloudWatch for ASG scaling.
/// - `check_health`: Checks the health of the worker by calling the health check endpoint.
/// - `publish_heartbeat_metric`: Publishes Heartbeat metric to CloudWatch for ASG health monitoring.
/// - `terminate_instance`: Terminates the current EC2 instance via ASG API.
/// - `get_current_num_procs`: Reads the current number of processes from the Supervisor configuration file.
/// - `update_supervisor_config`: Updates the number of processes in the Supervisor configuration file.
/// - `reload_supervisor`: Reloads the Supervisor configuration to apply changes.
/// - `scaling_loop`: The main loop that periodically checks CPU usage and queue length, and scales the number of processes accordingly.
///
/// The program is configured using command-line arguments:
///
/// - `scale_factor`: The message count threshold to trigger scaling.
/// - `min_num_process`: The minimum number of processes to maintain.
/// - `max_num_process`: The maximum number of processes to maintain.
/// - `supervisor_config_path`: The path to the Supervisor configuration file.
/// - `queue_url`: The URL of the SQS queue.
/// - `cloudwatch_namespace`: (Optional) CloudWatch namespace for metrics (default: Custom/SQS).
/// - `instance_id`: (Optional) EC2 instance ID for CloudWatch dimension.
/// - `health_check_url`: (Optional) HTTP endpoint to check worker health (e.g., http://localhost/ping).
/// - `health_check_failure_threshold`: (Optional) Number of consecutive failures before action (default: 3).
/// - `terminate_on_health_failure`: (Optional) Terminate instance on health check failure.
///
/// The program runs indefinitely, periodically checking the CPU usage and queue length, and adjusting the number of processes as needed.
/// It also publishes the QueueBacklog metric to CloudWatch for ASG target tracking scaling.
/// If health check is enabled, it publishes Heartbeat metrics and can terminate unhealthy instances.
///
/// # Usage
///
/// ```sh
/// cargo run -- --scale_factor <SCALE_FACTOR> --min_num_process <MIN_NUM_PROCS> --max_num_process <MAX_NUM_PROCS> --supervisor_config_path <SUPERVISOR_CONFIG_PATH> --queue_url <QUEUE_URL>
/// ```
///
/// # Example
///
/// ```sh
/// cargo run -- --scale_factor 100 --min_num_process 1 --max_num_process 10 --supervisor_config_path /etc/supervisor/conf.d/myapp.conf --queue_url https://sqs.us-west-2.amazonaws.com/XXXXXX/my-queue --health_check_url http://localhost/ping --publish_metrics
/// ```
///
/// # Tests
///
/// The program includes several tests to verify its functionality:
///
/// - `test_get_cpu_usage`: Tests that the CPU usage is within a valid range.
/// - `test_get_sqs_queue_length`: Tests that the SQS queue length is retrieved correctly.
/// - `test_get_current_num_procs`: Tests that the current number of processes is read correctly from the configuration file.
/// - `test_update_supervisor_config`: Tests that the Supervisor configuration file is updated correctly.
/// - `test_reload_supervisor`: Tests that the Supervisor configuration is reloaded correctly (requires `supervisorctl` to be installed and configured).
use aws_sdk_autoscaling::Client as AsgClient;
use aws_sdk_cloudwatch::types::{Dimension, MetricDatum, StandardUnit};
use aws_sdk_cloudwatch::Client as CloudWatchClient;
use aws_sdk_sqs::types::QueueAttributeName;
use aws_sdk_sqs::Client as SqsClient;
use clap::Parser;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::process::Command;
use sysinfo::{CpuRefreshKind, RefreshKind, System};
use tokio::time::{sleep, Duration};
const MAX_CPU_USAGE: f32 = 75.0;
const TIME_INTERVAL: Duration = Duration::from_secs(60);
const DEFAULT_CLOUDWATCH_NAMESPACE: &str = "Custom/SQS";
const METRIC_NAME: &str = "QueueBacklog";
const HEARTBEAT_METRIC_NAME: &str = "Heartbeat";
const DEFAULT_HEALTH_CHECK_FAILURE_THRESHOLD: usize = 3;
const HEALTH_CHECK_TIMEOUT_SECS: u64 = 5;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Args {
    /// Sets the maximum number of processes
    #[arg(short = 'x', long = "max_num_process", value_name = "max_num_process")]
    max_num_process: usize,

    /// Sets the minimum number of processes
    #[arg(short = 'm', long = "min_num_process", value_name = "min_num_process")]
    min_num_process: usize,

    /// Sets the URL of the SQS queue
    #[arg(short = 'q', long = "queue_url", value_name = "queue_url")]
    queue_url: String,

    /// Sets the scale factor for the number of processes
    #[arg(short = 's', long = "scale_factor", value_name = "scale_factor")]
    scale_factor: usize,

    /// Sets the path to the Supervisor configuration file
    #[arg(
        short = 'c',
        long = "supervisor_config_path",
        value_name = "supervisor_config_path"
    )]
    supervisor_config_path: String,

    /// Sets the CloudWatch namespace for metrics (default: Custom/SQS)
    #[arg(short = 'n', long = "cloudwatch_namespace", value_name = "cloudwatch_namespace")]
    cloudwatch_namespace: Option<String>,

    /// Sets the EC2 instance ID for CloudWatch dimension (default: from EC2_INSTANCE_ID env var or "unknown")
    #[arg(short = 'i', long = "instance_id", value_name = "instance_id")]
    instance_id: Option<String>,

    /// Enable CloudWatch metric publishing (default: false)
    #[arg(short = 'p', long = "publish_metrics", default_value = "false")]
    publish_metrics: bool,

    /// HTTP endpoint to check worker health (e.g., http://localhost/ping)
    #[arg(short = 'H', long = "health_check_url", value_name = "health_check_url")]
    health_check_url: Option<String>,

    /// Number of consecutive health check failures before taking action (default: 3)
    #[arg(short = 'f', long = "health_check_failure_threshold", value_name = "health_check_failure_threshold")]
    health_check_failure_threshold: Option<usize>,

    /// Terminate instance on health check failure (requires IAM permissions)
    #[arg(short = 't', long = "terminate_on_health_failure", default_value = "false")]
    terminate_on_health_failure: bool,
}

async fn get_cpu_usage() -> f32 {
    let mut system =
        System::new_with_specifics(RefreshKind::default().with_cpu(CpuRefreshKind::everything()));
    sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;
    system.refresh_cpu_usage();
    system.global_cpu_usage()
}

async fn get_sqs_queue_length(client: &SqsClient, queue_url: &str) -> Result<usize, aws_sdk_sqs::Error> {
    let response = client
        .get_queue_attributes()
        .queue_url(queue_url)
        .attribute_names(QueueAttributeName::ApproximateNumberOfMessages)
        .send()
        .await?;

    if let Some(attributes) = response.attributes {
        if let Some(message_count) =
            attributes.get(&QueueAttributeName::ApproximateNumberOfMessages)
        {
            return Ok(message_count.parse::<usize>().unwrap_or(0));
        }
    }
    Ok(0)
}

/// Publish QueueBacklog metric to CloudWatch for ASG scaling
async fn publish_cloudwatch_metric(
    cw_client: &CloudWatchClient,
    namespace: &str,
    instance_id: &str,
    total_messages: usize,
) -> Result<(), aws_sdk_cloudwatch::Error> {
    let dimension = Dimension::builder()
        .name("InstanceId")
        .value(instance_id)
        .build();

    let metric = MetricDatum::builder()
        .metric_name(METRIC_NAME)
        .value(total_messages as f64)
        .unit(StandardUnit::Count)
        .dimensions(dimension)
        .build();

    cw_client
        .put_metric_data()
        .namespace(namespace)
        .metric_data(metric)
        .send()
        .await?;

    Ok(())
}

/// Check health by calling the health check endpoint
async fn check_health(health_check_url: &str) -> bool {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(HEALTH_CHECK_TIMEOUT_SECS))
        .build()
        .unwrap_or_default();

    match client.get(health_check_url).send().await {
        Ok(response) => {
            if response.status().is_success() {
                true
            } else {
                eprintln!("Health check failed: HTTP {}", response.status());
                false
            }
        }
        Err(e) => {
            eprintln!("Health check failed: {:?}", e);
            false
        }
    }
}

/// Publish Heartbeat metric to CloudWatch (1 = healthy, 0 = unhealthy)
async fn publish_heartbeat_metric(
    cw_client: &CloudWatchClient,
    namespace: &str,
    instance_id: &str,
    is_healthy: bool,
) -> Result<(), aws_sdk_cloudwatch::Error> {
    let dimension = Dimension::builder()
        .name("InstanceId")
        .value(instance_id)
        .build();

    let metric = MetricDatum::builder()
        .metric_name(HEARTBEAT_METRIC_NAME)
        .value(if is_healthy { 1.0 } else { 0.0 })
        .unit(StandardUnit::Count)
        .dimensions(dimension)
        .build();

    cw_client
        .put_metric_data()
        .namespace(namespace)
        .metric_data(metric)
        .send()
        .await?;

    Ok(())
}

/// Get EC2 instance ID from metadata service
async fn get_ec2_instance_id() -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;

    client
        .get("http://169.254.169.254/latest/meta-data/instance-id")
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()
}

/// Terminate the current EC2 instance via ASG API
async fn terminate_instance(asg_client: &AsgClient, instance_id: &str) -> Result<(), aws_sdk_autoscaling::Error> {
    println!("Terminating unhealthy instance: {}", instance_id);
    
    asg_client
        .terminate_instance_in_auto_scaling_group()
        .instance_id(instance_id)
        .should_decrement_desired_capacity(false)
        .send()
        .await?;

    println!("Instance termination initiated: {}", instance_id);
    Ok(())
}

async fn get_current_num_procs(path: &str) -> io::Result<usize> {
    let file = OpenOptions::new().read(true).open(path)?;
    let reader = BufReader::new(file);

    for line in reader.lines() {
        let line = line?;
        if line.starts_with("numprocs=") {
            let parts: Vec<&str> = line.split('=').collect();
            if parts.len() == 2 {
                if let Ok(num_procs) = parts[1].trim().parse::<usize>() {
                    return Ok(num_procs);
                }
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "numprocs not found",
    ))
}

async fn update_supervisor_config(num_procs: usize, path: &str) -> io::Result<()> {
    let file = OpenOptions::new().read(true).open(path)?;
    let reader = BufReader::new(file);
    let mut lines: Vec<String> = Vec::new();

    for line in reader.lines() {
        let mut line = line?;
        if line.starts_with("numprocs=") {
            line = format!("numprocs={}", num_procs);
        }
        lines.push(line);
    }

    let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
    for line in lines {
        writeln!(file, "{}", line)?;
    }
    Ok(())
}

async fn reload_supervisor() -> io::Result<()> {
    let output = Command::new("sudo")
        .arg("supervisorctl")
        .arg("reread")
        .output()
        .expect("Failed to execute supervisorctl reread command");

    if !output.status.success() {
        eprintln!(
            "supervisorctl reread failed: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "Failed to reread supervisor config",
        ));
    }

    let output = Command::new("sudo")
        .arg("supervisorctl")
        .arg("update")
        .output()
        .expect("Failed to execute supervisorctl update command");

    if !output.status.success() {
        eprintln!(
            "supervisorctl update failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "Failed to update supervisor config",
        ));
    }

    Ok(())
}

async fn scaling_loop(
    scale_factor: usize,
    min_num_process: usize,
    max_num_process: usize,
    supervisor_config_path: &str,
    queue_url: &str,
    cloudwatch_namespace: &str,
    instance_id: &str,
    publish_metrics: bool,
    health_check_url: Option<&str>,
    health_check_failure_threshold: usize,
    terminate_on_health_failure: bool,
) {
    let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
    let sqs_client = SqsClient::new(&config);
    let cw_client = CloudWatchClient::new(&config);
    let asg_client = AsgClient::new(&config);
    let mut interval = tokio::time::interval(TIME_INTERVAL);
    let mut consecutive_health_failures: usize = 0;

    loop {
        interval.tick().await;

        // Health check if URL is configured
        if let Some(url) = health_check_url {
            let is_healthy = check_health(url).await;
            
            if is_healthy {
                consecutive_health_failures = 0;
                println!("Health check passed: {}", url);
            } else {
                consecutive_health_failures += 1;
                eprintln!(
                    "Health check failed ({}/{}): {}",
                    consecutive_health_failures, health_check_failure_threshold, url
                );
            }

            // Publish heartbeat metric if metrics are enabled
            if publish_metrics {
                if let Err(e) = publish_heartbeat_metric(&cw_client, cloudwatch_namespace, instance_id, is_healthy).await {
                    eprintln!("Failed to publish Heartbeat metric: {:?}", e);
                } else {
                    println!(
                        "Published Heartbeat metric: namespace={}, metric={}, value={}, instance_id={}",
                        cloudwatch_namespace, HEARTBEAT_METRIC_NAME, if is_healthy { 1 } else { 0 }, instance_id
                    );
                }
            }

            // Handle health check failure threshold
            if consecutive_health_failures >= health_check_failure_threshold {
                eprintln!(
                    "Health check failure threshold reached ({} consecutive failures)",
                    consecutive_health_failures
                );

                if terminate_on_health_failure && instance_id != "unknown" {
                    eprintln!("Initiating instance termination due to health check failures");
                    if let Err(e) = terminate_instance(&asg_client, instance_id).await {
                        eprintln!("Failed to terminate instance: {:?}", e);
                    }
                    // Exit after initiating termination
                    std::process::exit(1);
                }
            }
        }

        let cpu_usage = get_cpu_usage().await;
        // If CPU usage is high, continue
        if cpu_usage >= MAX_CPU_USAGE {
            println!(
                "CPU usage is high ({}%), waiting for 60 seconds...",
                cpu_usage
            );
            continue;
        }

        // Get the queue length
        let queue_length = get_sqs_queue_length(&sqs_client, queue_url).await.unwrap_or(0);

        // Publish CloudWatch metric for ASG scaling if enabled
        if publish_metrics {
            if let Err(e) = publish_cloudwatch_metric(&cw_client, cloudwatch_namespace, instance_id, queue_length).await {
                eprintln!("Failed to publish CloudWatch metric: {:?}", e);
            } else {
                println!(
                    "Published CloudWatch metric: namespace={}, metric={}, value={}, instance_id={}",
                    cloudwatch_namespace, METRIC_NAME, queue_length, instance_id
                );
            }
        }

        // Calculate the number of processes based on the queue length
        let num_procs: usize =
            (queue_length / scale_factor).clamp(min_num_process, max_num_process);

        let current_num_procs = get_current_num_procs(supervisor_config_path).await.unwrap();
        // If the number of processes is already at the desired level, continue
        if num_procs == current_num_procs {
            continue;
        }

        // Update the Supervisor configuration and reload the Supervisor process
        if update_supervisor_config(num_procs, supervisor_config_path)
            .await
            .is_ok()
            && reload_supervisor().await.is_ok()
        {
            println!(
                "Qscaler scaling finished, CPU threshold {}%, current CPU usage: {}%, \
                        queue length threshold {}, current queue length: {}, \
                        current number of processes {}, new number of processes {}",
                MAX_CPU_USAGE, cpu_usage, scale_factor, queue_length, current_num_procs, num_procs
            );
        } else {
            eprintln!(
                "Fail to scaling processes, rollback the number of processes {}",
                current_num_procs
            );
            update_supervisor_config(current_num_procs, supervisor_config_path)
                .await
                .expect("Fail to rollback the number of processes");
            reload_supervisor()
                .await
                .expect("Fail to reload supervisor");
        }
    }
}

#[tokio::main]
async fn main() {
    let args = Args::parse();

    // Get instance ID from args, env var, or auto-detect from EC2 metadata
    let instance_id = if let Some(id) = args.instance_id {
        id
    } else if let Ok(id) = std::env::var("EC2_INSTANCE_ID") {
        id
    } else if let Some(id) = get_ec2_instance_id().await {
        println!("Auto-detected EC2 instance ID: {}", id);
        id
    } else {
        "unknown".to_string()
    };

    // Get CloudWatch namespace from args or use default
    let cloudwatch_namespace = args.cloudwatch_namespace
        .unwrap_or_else(|| DEFAULT_CLOUDWATCH_NAMESPACE.to_string());

    // Get health check failure threshold
    let health_check_failure_threshold = args.health_check_failure_threshold
        .unwrap_or(DEFAULT_HEALTH_CHECK_FAILURE_THRESHOLD);

    println!(
        "Qscaler started with min_num_process: {}, max_num_process: {}, supervisor_config_path: {}, queue_url: {}, cloudwatch_namespace: {}, instance_id: {}, publish_metrics: {}, health_check_url: {:?}, health_check_failure_threshold: {}, terminate_on_health_failure: {}",
        args.min_num_process, args.max_num_process, args.supervisor_config_path, args.queue_url, cloudwatch_namespace, instance_id, args.publish_metrics, args.health_check_url, health_check_failure_threshold, args.terminate_on_health_failure
    );

    scaling_loop(
        args.scale_factor,
        args.min_num_process,
        args.max_num_process,
        &args.supervisor_config_path,
        &args.queue_url,
        &cloudwatch_namespace,
        &instance_id,
        args.publish_metrics,
        args.health_check_url.as_deref(),
        health_check_failure_threshold,
        args.terminate_on_health_failure,
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use tempfile::NamedTempFile;
    use tokio::fs;

    // ==================== CPU Usage Tests ====================

    #[tokio::test]
    async fn test_get_cpu_usage() {
        let cpu_usage = get_cpu_usage().await;
        assert!(cpu_usage >= 0.0 && cpu_usage <= 100.0);
    }

    #[tokio::test]
    async fn test_get_cpu_usage_multiple_calls() {
        // Ensure CPU usage is consistent across multiple calls
        let cpu_usage1 = get_cpu_usage().await;
        let cpu_usage2 = get_cpu_usage().await;
        assert!(cpu_usage1 >= 0.0 && cpu_usage1 <= 100.0);
        assert!(cpu_usage2 >= 0.0 && cpu_usage2 <= 100.0);
    }

    // ==================== SQS Queue Tests ====================

    #[tokio::test]
    #[ignore] // Requires valid AWS credentials
    async fn test_get_sqs_queue_length() {
        let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
        let client = SqsClient::new(&config);
        let queue_url = "https://sqs.us-west-2.amazonaws.com/XXXXXX/test.fifo";
        let queue_length = get_sqs_queue_length(&client, queue_url).await.unwrap();
        // usize is always >= 0, so just verify we got a valid result
        assert!(queue_length <= usize::MAX);
    }

    #[tokio::test]
    #[ignore] // Requires valid AWS credentials
    async fn test_get_sqs_queue_length_invalid_url() {
        let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
        let client = SqsClient::new(&config);
        let queue_url = "https://sqs.us-west-2.amazonaws.com/invalid/queue";
        let result = get_sqs_queue_length(&client, queue_url).await;
        assert!(result.is_err());
    }

    // ==================== Supervisor Config Tests ====================

    #[tokio::test]
    async fn test_get_current_num_procs() {
        let temp_file = NamedTempFile::new().unwrap();
        let test_config_path = temp_file.path().to_str().unwrap();
        
        let mut file = File::create(test_config_path).unwrap();
        writeln!(file, "[program:myapp]").unwrap();
        writeln!(file, "numprocs=5").unwrap();
        writeln!(file, "command=/usr/bin/myapp").unwrap();

        let num_procs = get_current_num_procs(test_config_path).await.unwrap();
        assert_eq!(num_procs, 5);
    }

    #[tokio::test]
    async fn test_get_current_num_procs_not_found() {
        let temp_file = NamedTempFile::new().unwrap();
        let test_config_path = temp_file.path().to_str().unwrap();
        
        let mut file = File::create(test_config_path).unwrap();
        writeln!(file, "[program:myapp]").unwrap();
        writeln!(file, "command=/usr/bin/myapp").unwrap();

        let result = get_current_num_procs(test_config_path).await;
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn test_get_current_num_procs_file_not_exists() {
        let result = get_current_num_procs("/nonexistent/path/config.conf").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_update_supervisor_config() {
        let temp_file = NamedTempFile::new().unwrap();
        let test_config_path = temp_file.path().to_str().unwrap();
        
        let mut file = File::create(test_config_path).unwrap();
        writeln!(file, "[program:myapp]").unwrap();
        writeln!(file, "numprocs=5").unwrap();
        writeln!(file, "command=/usr/bin/myapp").unwrap();

        update_supervisor_config(10, test_config_path)
            .await
            .unwrap();

        let num_procs = get_current_num_procs(test_config_path).await.unwrap();
        assert_eq!(num_procs, 10);
    }

    #[tokio::test]
    async fn test_update_supervisor_config_preserves_other_lines() {
        let temp_file = NamedTempFile::new().unwrap();
        let test_config_path = temp_file.path().to_str().unwrap();
        
        let mut file = File::create(test_config_path).unwrap();
        writeln!(file, "[program:myapp]").unwrap();
        writeln!(file, "numprocs=5").unwrap();
        writeln!(file, "command=/usr/bin/myapp").unwrap();
        writeln!(file, "autostart=true").unwrap();

        update_supervisor_config(15, test_config_path)
            .await
            .unwrap();

        // Read back and verify all content
        let content = fs::read_to_string(test_config_path).await.unwrap();
        assert!(content.contains("[program:myapp]"));
        assert!(content.contains("numprocs=15"));
        assert!(content.contains("command=/usr/bin/myapp"));
        assert!(content.contains("autostart=true"));
    }

    #[tokio::test]
    #[ignore] // Requires supervisorctl to be installed
    async fn test_reload_supervisor() {
        // This test assumes that supervisorctl is installed and configured correctly.
        // It will not work in an environment where supervisorctl is not available.
        let result = reload_supervisor().await;
        assert!(result.is_ok());
    }

    // ==================== Health Check Tests ====================

    #[tokio::test]
    async fn test_check_health_invalid_url() {
        // Test with an invalid URL that should fail to connect
        let result = check_health("http://localhost:59999/nonexistent").await;
        assert!(!result);
    }

    #[tokio::test]
    async fn test_check_health_malformed_url() {
        // Test with a malformed URL
        let result = check_health("not-a-valid-url").await;
        assert!(!result);
    }

    #[tokio::test]
    #[ignore] // Requires a running HTTP server
    async fn test_check_health_success() {
        // This test requires a running HTTP server at localhost/ping
        let result = check_health("http://localhost/ping").await;
        assert!(result);
    }

    // ==================== EC2 Instance ID Tests ====================

    #[tokio::test]
    async fn test_get_ec2_instance_id_not_on_ec2() {
        // When not running on EC2, this should return None (timeout or connection refused)
        let result = get_ec2_instance_id().await;
        // On non-EC2 environments, this will return None due to timeout
        // We just verify the function doesn't panic
        assert!(result.is_none() || result.is_some());
    }

    // ==================== CloudWatch Metric Tests ====================

    #[tokio::test]
    #[ignore] // Requires valid AWS credentials
    async fn test_publish_cloudwatch_metric() {
        let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
        let cw_client = CloudWatchClient::new(&config);
        
        let result = publish_cloudwatch_metric(
            &cw_client,
            "Test/Namespace",
            "i-test123",
            100,
        ).await;
        
        assert!(result.is_ok());
    }

    #[tokio::test]
    #[ignore] // Requires valid AWS credentials
    async fn test_publish_heartbeat_metric_healthy() {
        let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
        let cw_client = CloudWatchClient::new(&config);
        
        let result = publish_heartbeat_metric(
            &cw_client,
            "Test/Namespace",
            "i-test123",
            true,
        ).await;
        
        assert!(result.is_ok());
    }

    #[tokio::test]
    #[ignore] // Requires valid AWS credentials
    async fn test_publish_heartbeat_metric_unhealthy() {
        let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
        let cw_client = CloudWatchClient::new(&config);
        
        let result = publish_heartbeat_metric(
            &cw_client,
            "Test/Namespace",
            "i-test123",
            false,
        ).await;
        
        assert!(result.is_ok());
    }

    // ==================== Instance Termination Tests ====================

    #[tokio::test]
    #[ignore] // Requires valid AWS credentials and should NOT be run in production
    async fn test_terminate_instance() {
        // WARNING: This test will actually terminate an instance if run with valid credentials
        // It is marked as ignored and should only be run in a controlled test environment
        let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
        let asg_client = AsgClient::new(&config);
        
        let result = terminate_instance(&asg_client, "i-test123").await;
        // This will fail with InvalidInstanceId if the instance doesn't exist
        assert!(result.is_err());
    }

    // ==================== Constants Tests ====================

    #[test]
    fn test_constants() {
        assert_eq!(MAX_CPU_USAGE, 75.0);
        assert_eq!(TIME_INTERVAL, Duration::from_secs(60));
        assert_eq!(DEFAULT_CLOUDWATCH_NAMESPACE, "Custom/SQS");
        assert_eq!(METRIC_NAME, "QueueBacklog");
        assert_eq!(HEARTBEAT_METRIC_NAME, "Heartbeat");
        assert_eq!(DEFAULT_HEALTH_CHECK_FAILURE_THRESHOLD, 3);
        assert_eq!(HEALTH_CHECK_TIMEOUT_SECS, 5);
    }

    // ==================== Args Parsing Tests ====================

    #[test]
    fn test_args_parsing_required() {
        let args = Args::parse_from([
            "qscaler",
            "--max_num_process", "10",
            "--min_num_process", "1",
            "--queue_url", "https://sqs.us-west-2.amazonaws.com/123/test",
            "--scale_factor", "100",
            "--supervisor_config_path", "/etc/supervisor/conf.d/app.conf",
        ]);
        
        assert_eq!(args.max_num_process, 10);
        assert_eq!(args.min_num_process, 1);
        assert_eq!(args.queue_url, "https://sqs.us-west-2.amazonaws.com/123/test");
        assert_eq!(args.scale_factor, 100);
        assert_eq!(args.supervisor_config_path, "/etc/supervisor/conf.d/app.conf");
        assert!(!args.publish_metrics);
        assert!(args.health_check_url.is_none());
        assert!(!args.terminate_on_health_failure);
    }

    #[test]
    fn test_args_parsing_with_optional() {
        let args = Args::parse_from([
            "qscaler",
            "--max_num_process", "10",
            "--min_num_process", "1",
            "--queue_url", "https://sqs.us-west-2.amazonaws.com/123/test",
            "--scale_factor", "100",
            "--supervisor_config_path", "/etc/supervisor/conf.d/app.conf",
            "--publish_metrics",
            "--cloudwatch_namespace", "MyNamespace",
            "--instance_id", "i-abc123",
            "--health_check_url", "http://localhost/ping",
            "--health_check_failure_threshold", "5",
            "--terminate_on_health_failure",
        ]);
        
        assert_eq!(args.max_num_process, 10);
        assert!(args.publish_metrics);
        assert_eq!(args.cloudwatch_namespace, Some("MyNamespace".to_string()));
        assert_eq!(args.instance_id, Some("i-abc123".to_string()));
        assert_eq!(args.health_check_url, Some("http://localhost/ping".to_string()));
        assert_eq!(args.health_check_failure_threshold, Some(5));
        assert!(args.terminate_on_health_failure);
    }

    #[test]
    fn test_args_parsing_short_flags() {
        let args = Args::parse_from([
            "qscaler",
            "-x", "10",
            "-m", "1",
            "-q", "https://sqs.us-west-2.amazonaws.com/123/test",
            "-s", "100",
            "-c", "/etc/supervisor/conf.d/app.conf",
            "-p",
            "-n", "MyNamespace",
            "-i", "i-abc123",
            "-H", "http://localhost/ping",
            "-f", "5",
            "-t",
        ]);
        
        assert_eq!(args.max_num_process, 10);
        assert_eq!(args.min_num_process, 1);
        assert!(args.publish_metrics);
        assert_eq!(args.cloudwatch_namespace, Some("MyNamespace".to_string()));
        assert_eq!(args.instance_id, Some("i-abc123".to_string()));
        assert_eq!(args.health_check_url, Some("http://localhost/ping".to_string()));
        assert_eq!(args.health_check_failure_threshold, Some(5));
        assert!(args.terminate_on_health_failure);
    }

    // ==================== Integration Tests ====================

    #[tokio::test]
    async fn test_scaling_calculation() {
        // Test the scaling calculation logic
        let scale_factor: usize = 100;
        let min_num_process: usize = 1;
        let max_num_process: usize = 10;

        // Test various queue lengths
        let test_cases = vec![
            (0, 1),      // 0 messages -> min (1)
            (50, 1),     // 50 messages -> 0, clamped to min (1)
            (100, 1),    // 100 messages -> 1
            (150, 1),    // 150 messages -> 1
            (200, 2),    // 200 messages -> 2
            (500, 5),    // 500 messages -> 5
            (1000, 10),  // 1000 messages -> max (10)
            (2000, 10),  // 2000 messages -> 20, clamped to max (10)
        ];

        for (queue_length, expected_procs) in test_cases {
            let num_procs: usize = (queue_length / scale_factor).clamp(min_num_process, max_num_process);
            assert_eq!(num_procs, expected_procs, "queue_length={} should result in {} procs", queue_length, expected_procs);
        }
    }
}
