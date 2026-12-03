//! `plugin-ros2-bridge` binary: verifies ROS 2 `Lyrical Luth` runtime availability and
//! exits with an explicit error when the ROS 2 installation or `ros2-rclrs` feature is missing.
//!
//! When invoked explicitly with `--mock-in-memory`, serves the Waist-2 NDJSON `stdio` bridge
//! over an in-memory double for offline protocol conformance only (never pretending to be
//! a live ROS 2 DDS node).

#![forbid(unsafe_code)]

use std::env;
use std::io;

use monoagens_body_kit::{PersistentBodyRuntime, load_state_dir_from_env};
use plugin_ros2_bridge::{
    InMemoryRos2Backend, Ros2BridgeBody, Ros2ServiceSpec, Ros2TopicSpec,
    check_ros2_runtime_available,
};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mock_in_memory = args.iter().any(|arg| arg == "--mock-in-memory");

    if mock_in_memory {
        eprintln!(
            "plugin-ros2-bridge: --mock-in-memory active (offline Waist-2 protocol double; no live ROS 2 DDS runtime)"
        );
        let mut runtime = PersistentBodyRuntime::new(load_state_dir_from_env());
        let mut body = Ros2BridgeBody::new(
            "rover",
            vec![Ros2TopicSpec {
                topic: "/cmd_vel".to_owned(),
                msg_type: "geometry_msgs/msg/Twist".to_owned(),
                description: "Publish velocity command".to_owned(),
            }],
            vec![Ros2ServiceSpec {
                service: "/reset_odom".to_owned(),
                srv_type: "std_srvs/srv/Trigger".to_owned(),
                description: "Reset odometry".to_owned(),
            }],
            InMemoryRos2Backend::default(),
        );
        let stdin = io::stdin();
        let stdout = io::stdout();
        if let Err(err) = runtime.run_stdio(stdin.lock(), stdout.lock(), &mut body) {
            eprintln!("plugin-ros2-bridge stdio error: {err}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(err) = check_ros2_runtime_available() {
        eprintln!("plugin-ros2-bridge: {err}");
        std::process::exit(1);
    }

    #[cfg(feature = "ros2-rclrs")]
    {
        if let Err(err) = plugin_ros2_bridge::rclrs_backend::init_ros2_node("monoagens_bridge") {
            eprintln!("plugin-ros2-bridge init failed: {err}");
            std::process::exit(1);
        }
    }
}
