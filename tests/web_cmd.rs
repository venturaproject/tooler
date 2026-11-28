mod common;
use common::tooler;

#[test]
fn web_refuses_to_bind_to_a_non_loopback_address() {
    let (mut cmd, _dir) = tooler();

    let output = cmd
        .args(["web", "--bind", "0.0.0.0:8643"])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    assert!(String::from_utf8_lossy(&output).contains("only accepts loopback addresses"));
}
