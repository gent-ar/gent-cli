use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn a_client_that_closes_the_input_ends_the_mcp_server_successfully_after_its_replies() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_gent"))
        .args(["--no-autostart", "mcp", "chat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
    )
    .unwrap();
    writeln!(input, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"gent_goal_get"}}}}"#
    )
    .unwrap();
    drop(input);
    let output = server.wait_with_output().unwrap();
    assert!(output.status.success());
    let ids: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["id"].clone())
        .collect();
    assert_eq!(ids, [1, 2, 3]);
}
