//! Tests for [`super::RpcMethod`] and [`super::RpcSpan`].

use super::*;

use crate::testing::capture_spans;

#[test]
fn record_user_sets_user_id_and_user_name() {
    let (capture, _guard) = capture_spans();
    let (span, _) = RpcSpan::open("/pkg.Service/Method");

    span.record_user("alice", Some("alice.smith"));

    assert_eq!(capture.field("rpc", "user_id").as_deref(), Some("alice"));
    assert_eq!(
        capture.field("rpc", "user_name").as_deref(),
        Some("alice.smith")
    );
}

#[test]
fn record_user_without_a_preferred_username_leaves_user_name_unset() {
    let (capture, _guard) = capture_spans();
    let (span, _) = RpcSpan::open("/pkg.Service/Method");

    span.record_user("alice", None);

    assert_eq!(capture.field("rpc", "user_id").as_deref(), Some("alice"));
    assert_eq!(capture.field("rpc", "user_name"), None);
}

#[test]
fn a_span_with_no_recorded_user_has_neither_field() {
    let (capture, _guard) = capture_spans();
    let (_span, _) = RpcSpan::open("/pkg.Service/Method");

    assert_eq!(capture.field("rpc", "user_id"), None);
    assert_eq!(capture.field("rpc", "user_name"), None);
}

#[test]
fn rpc_method_parses_a_grpc_path() {
    assert_eq!(
        RpcMethod::from_path("/services.example.ExampleDB/getEndPointOne"),
        Some(RpcMethod {
            service: "services.example.ExampleDB".into(),
            method: "getEndPointOne".into(),
        })
    );
}

#[test]
fn a_known_method_that_disagrees_with_the_path_is_ignored() {
    let known = RpcMethod {
        service: "pkg.Service".into(),
        method: "Other".into(),
    };

    let parsed = RpcMethod::from_path_reusing("/pkg.Service/Do", Some(known)).unwrap();

    assert_eq!(parsed.method, "Do");
}

#[test]
fn a_known_method_does_not_rescue_a_malformed_path() {
    let known = RpcMethod {
        service: "pkg.Service".into(),
        method: "Do".into(),
    };

    assert_eq!(RpcMethod::from_path_reusing("/a/b/c", Some(known)), None);
}

#[test]
fn rpc_method_rejects_malformed_paths() {
    for path in [
        "",
        "/",
        "//",
        "/Service",
        "/Service/",
        "//Method",
        "Service/Method",
        "/a/b/c",
    ] {
        assert_eq!(RpcMethod::from_path(path), None, "path {path:?}");
    }
}
