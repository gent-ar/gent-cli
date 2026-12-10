use std::collections::BTreeMap;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum RootSignatureError {
    #[error("the signer is not a trusted release root")]
    UnknownSigner,
    #[error("the release root signature is invalid")]
    InvalidSignature,
}

pub(crate) fn verify(
    root_keys: &BTreeMap<String, VerifyingKey>,
    key_id: &str,
    payload: &serde_json::Value,
    signature_hex: &str,
) -> Result<(), RootSignatureError> {
    let key = root_keys
        .get(key_id)
        .ok_or(RootSignatureError::UnknownSigner)?;
    let lowercase_hex = signature_hex
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'));
    let signature = (signature_hex.len() == 128 && lowercase_hex)
        .then(|| hex::decode(signature_hex).ok())
        .flatten()
        .and_then(|bytes| Signature::from_slice(&bytes).ok())
        .ok_or(RootSignatureError::InvalidSignature)?;
    let message = serde_json::to_vec(payload).map_err(|_| RootSignatureError::InvalidSignature)?;
    key.verify(&message, &signature)
        .map_err(|_| RootSignatureError::InvalidSignature)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    use super::{RootSignatureError, verify};

    fn signed(payload: &serde_json::Value) -> String {
        hex::encode(
            SigningKey::from_bytes(&[7; 32])
                .sign(&serde_json::to_vec(payload).unwrap())
                .to_bytes(),
        )
    }

    fn roots() -> BTreeMap<String, ed25519_dalek::VerifyingKey> {
        BTreeMap::from([(
            "root".to_owned(),
            SigningKey::from_bytes(&[7; 32]).verifying_key(),
        )])
    }

    #[test]
    fn accepts_the_root_signature_over_the_canonical_payload() {
        let payload = json!({"b": 1, "a": "x"});
        assert_eq!(
            verify(&roots(), "root", &payload, &signed(&payload)),
            Ok(())
        );
    }

    #[test]
    fn refuses_unknown_signers_altered_payloads_and_malformed_signatures() {
        let payload = json!({"revision": 2});
        let signature = signed(&payload);
        assert_eq!(
            verify(&roots(), "other", &payload, &signature),
            Err(RootSignatureError::UnknownSigner)
        );
        assert_eq!(
            verify(&roots(), "root", &json!({"revision": 3}), &signature),
            Err(RootSignatureError::InvalidSignature)
        );
        assert_eq!(
            verify(&roots(), "root", &payload, &signature.to_uppercase()),
            Err(RootSignatureError::InvalidSignature)
        );
    }
}
