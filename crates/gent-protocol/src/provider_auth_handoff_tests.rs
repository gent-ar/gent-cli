use super::*;

#[test]
fn versioned_device_method_cannot_enter_legacy_selection() {
    let legacy = serde_json::json!({"type":"selectMethod","body":{"requestId":"select","selection":{"challengeId":"auth-1","method":"deviceVerification"}}});
    assert!(serde_json::from_value::<ProviderAuthFrame>(legacy).is_err());
    let extension = ProviderAuthFrame::HandoffSelectMethod {
        request_id: "select".into(),
        challenge_id: "auth-1".into(),
        method: ProviderAuthHandoffMethod::DeviceVerification,
    };
    extension.validate().unwrap();
    assert_eq!(
        serde_json::from_value::<ProviderAuthFrame>(serde_json::to_value(&extension).unwrap())
            .unwrap(),
        extension
    );
}

#[test]
fn handoff_response_does_not_accept_client_secret_fields() {
    let request = serde_json::json!({"type":"handoffSelectMethod","body":{"requestId":"select","challengeId":"auth-1","method":"deviceVerification","deviceCode":"private"}});
    assert!(serde_json::from_value::<ProviderAuthFrame>(request).is_err());
}

#[test]
fn a_submitted_code_crosses_the_wire_but_never_debug_output() {
    let wire = serde_json::json!({"type":"handoffSubmitCode","body":{"requestId":"code","challengeId":"auth-1","code":"private-code"}});
    let frame = serde_json::from_value::<ProviderAuthFrame>(wire.clone()).unwrap();
    frame.validate().unwrap();
    assert_eq!(serde_json::to_value(&frame).unwrap(), wire);
    assert!(!format!("{frame:?}").contains("private-code"));
    let blank = serde_json::json!({"type":"handoffSubmitCode","body":{"requestId":"code","challengeId":"auth-1","code":" "}});
    assert!(
        serde_json::from_value::<ProviderAuthFrame>(blank)
            .unwrap()
            .validate()
            .is_err()
    );
}
