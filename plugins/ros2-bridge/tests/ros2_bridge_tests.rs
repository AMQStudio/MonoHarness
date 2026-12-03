use std::process::Command;

use monoagens_body_kit::PersistentBodyRuntime;
use monoagens_body_sdk::{
    ActionExecuteParams, ActionId, ActorId, ApprovalResolveParams, ApprovalResolveResult,
    Audience, BodyDiscoverParams, BodyHandler, CapabilityId, HAct, OpaquePayload, PlaceId,
    ReceiptOutcome, RpcId, StateQueryParams, StateQueryResult, StateQueryStatus, Time,
    Waist2ErrorCode, Waist2Headers, Waist2Method, Waist2Request, Waist2Response,
};
use plugin_ros2_bridge::{
    InMemoryRos2Backend, Ros2BridgeBody, Ros2ServiceSpec, Ros2TopicSpec,
    check_ros2_runtime_available,
};
use tempfile::TempDir;

#[test]
fn ros2_mapping_translates_topics_services_and_enforces_place_and_capability() {
    let mut bridge = Ros2BridgeBody::new(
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

    let disc = bridge
        .discover(BodyDiscoverParams {
            headers: Waist2Headers::new("d1"),
            body_id: None,
        })
        .expect("discover");
    assert_eq!(disc.places, vec![PlaceId::new("ros2:rover")]);
    assert_eq!(disc.capabilities.len(), 2);

    let res = bridge
        .execute(ActionExecuteParams {
            headers: Waist2Headers::new("k-pub"),
            action_id: ActionId::new("act-ros-pub"),
            capability_id: CapabilityId::new("ros2.rover.pub.cmd_vel"),
            places: vec![PlaceId::new("ros2:rover")],
            audience: Audience::new([ActorId::new("per_owner")]),
            payload: OpaquePayload::from_bytes(b"linear=0.5".as_slice()),
            timeout_ms: Some(1_000),
            h_act: None,
        })
        .expect("publish");
    assert_eq!(res.receipt.expect("r").outcome, ReceiptOutcome::Done);
    assert_eq!(
        bridge.backend().published,
        vec![("/cmd_vel".to_owned(), b"linear=0.5".to_vec())]
    );

    // Unknown capability -> -32001.
    let err = bridge
        .execute(ActionExecuteParams {
            headers: Waist2Headers::new("k-bad"),
            action_id: ActionId::new("act-bad"),
            capability_id: CapabilityId::new("ros2.rover.pub.unknown"),
            places: vec![PlaceId::new("ros2:rover")],
            audience: Audience::new([ActorId::new("per_owner")]),
            payload: OpaquePayload::from_bytes(b"".as_slice()),
            timeout_ms: Some(1_000),
            h_act: None,
        })
        .expect_err("unknown cap");
    assert_eq!(err.error_code(), Some(Waist2ErrorCode::UnknownCapability));

    // Percept translation attaches ros2:<node> place and non-empty audience.
    let p = bridge.translate_topic_message(
        "/odom",
        b"x=1.0",
        Audience::new([ActorId::new("per_owner")]),
        Time::from_millis(500),
        "p-1",
    );
    assert_eq!(p.place, PlaceId::new("ros2:rover"));
    assert!(p.audience.as_ref().is_some_and(|a| !a.is_empty()));
}

#[test]
fn ros2_binary_exits_with_clear_error_when_runtime_is_missing() {
    assert!(check_ros2_runtime_available().is_err());

    let bin = env!("CARGO_BIN_EXE_plugin-ros2-bridge");
    let out = Command::new(bin).output().expect("run plugin-ros2-bridge");
    assert!(
        !out.status.success(),
        "plugin-ros2-bridge must fail loudly without ROS 2 runtime"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ROS 2 Lyrical Luth runtime unavailable"),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn ros2_offline_mock_runtime_handles_held_idempotency_and_crash_journal() {
    let tmp = TempDir::new().expect("tempdir");
    let mut rt = PersistentBodyRuntime::new(Some(tmp.path().to_path_buf()));
    let mut bridge = Ros2BridgeBody::new(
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

    // 1. Idempotency replay executes once.
    let exec_req = serde_json::to_string(&Waist2Request::new(
        Some(RpcId::Int(1)),
        Waist2Method::ActionExecute,
        ActionExecuteParams {
            headers: Waist2Headers::new("k-idem"),
            action_id: ActionId::new("act-ros-idem"),
            capability_id: CapabilityId::new("ros2.rover.pub.cmd_vel"),
            places: vec![PlaceId::new("ros2:rover")],
            audience: Audience::new([ActorId::new("per_owner")]),
            payload: OpaquePayload::from_bytes(b"v=1".as_slice()),
            timeout_ms: Some(1_000),
            h_act: None,
        },
    ))
    .expect("encode");
    let r1 = rt.dispatch_line(&exec_req, &mut bridge).expect("r1");
    let r2 = rt.dispatch_line(&exec_req, &mut bridge).expect("r2");
    assert_eq!(r1, r2);
    assert_eq!(bridge.backend().published.len(), 1);

    // 2. Held -> approval/resolve -> terminal state/query across restart.
    let hold_req = serde_json::to_string(&Waist2Request::new(
        Some(RpcId::Int(2)),
        Waist2Method::ActionExecute,
        ActionExecuteParams {
            headers: Waist2Headers::new("k-hold"),
            action_id: ActionId::new("act-ros-hold"),
            capability_id: CapabilityId::new("ros2.rover.srv.reset_odom"),
            places: vec![PlaceId::new("ros2:rover")],
            audience: Audience::new([ActorId::new("per_owner")]),
            payload: OpaquePayload::from_bytes(b"hold".as_slice()),
            timeout_ms: Some(1_000),
            h_act: Some(HAct::new("blake3:ros-hold")),
        },
    ))
    .expect("encode");
    let hold_resp: Waist2Response<monoagens_body_sdk::ActionExecuteResult> =
        serde_json::from_str(&rt.dispatch_line(&hold_req, &mut bridge).expect("hold"))
            .expect("decode");
    assert_eq!(
        hold_resp.result.expect("res").receipt.expect("r").outcome,
        ReceiptOutcome::Held
    );

    let approve_req = serde_json::to_string(&Waist2Request::new(
        Some(RpcId::Int(3)),
        Waist2Method::ApprovalResolve,
        ApprovalResolveParams {
            headers: Waist2Headers::new("k-approve"),
            action_id: ActionId::new("act-ros-hold"),
            h_act: HAct::new("blake3:ros-hold"),
            state_epoch: 1,
            approved: true,
            resolver: ActorId::new("per_owner"),
            resolved_at_ms: Time::from_millis(2_000),
            signature: None,
            out_of_band_channel: false,
        },
    ))
    .expect("encode");
    let approve_resp: Waist2Response<ApprovalResolveResult> =
        serde_json::from_str(&rt.dispatch_line(&approve_req, &mut bridge).expect("approve"))
            .expect("decode");
    assert!(approve_resp.result.expect("res").applied);

    let mut rt_restarted = PersistentBodyRuntime::new(Some(tmp.path().to_path_buf()));
    let sq_req = serde_json::to_string(&Waist2Request::new(
        Some(RpcId::Int(4)),
        Waist2Method::StateQuery,
        StateQueryParams {
            headers: Waist2Headers::new("k-sq"),
            action_id: ActionId::new("act-ros-hold"),
        },
    ))
    .expect("encode");
    let sq_resp: Waist2Response<StateQueryResult> =
        serde_json::from_str(&rt_restarted.dispatch_line(&sq_req, &mut bridge).expect("sq"))
            .expect("decode");
    assert!(matches!(
        sq_resp.result.expect("sq").status,
        StateQueryStatus::Terminal { receipt } if receipt.outcome == ReceiptOutcome::Done
    ));
}
