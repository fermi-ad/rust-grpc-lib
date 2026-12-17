//! SIGTERM changes the process's signal handlers; run it in its own binary.

// This test only pulls in what the support module uses.
// Need to silence warnings about the other dev dependencies being unused.
#![allow(unused_crate_dependencies)]
#![cfg(unix)]

mod support;

#[tokio::test]
async fn sigterm_drains_the_server() {
    support::assert_graceful_shutdown("-TERM").await;
}
