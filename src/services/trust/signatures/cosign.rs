use super::{CosignPublicKey, SignatureScheme, SignatureVerificationStatus};
use sigstore::crypto::{CosignVerificationKey, Signature};

pub fn verify_cosign_signature(
    bytes: &[u8],
    signature_contents: &str,
    trusted_keys: &[CosignPublicKey],
) -> SignatureVerificationStatus {
    if trusted_keys.is_empty() {
        return SignatureVerificationStatus::NoTrustedKeyMatched;
    }

    let signature = signature_contents.trim();
    let mut saw_valid_key = false;
    let mut saw_parse_error = false;

    for key in trusted_keys {
        let Ok(verification_key) = CosignVerificationKey::try_from_pem(key.key.as_bytes()) else {
            saw_parse_error = true;
            continue;
        };

        saw_valid_key = true;

        if verification_key
            .verify_signature(Signature::Base64Encoded(signature.as_bytes()), bytes)
            .is_ok()
        {
            return SignatureVerificationStatus::Verified {
                scheme: SignatureScheme::Cosign,
                key_id: key.id.clone(),
                signature_asset: String::new(),
            };
        }
    }

    if !saw_valid_key && saw_parse_error {
        SignatureVerificationStatus::InvalidSignature
    } else {
        SignatureVerificationStatus::NoTrustedKeyMatched
    }
}

#[cfg(test)]
mod tests {
    use super::verify_cosign_signature;
    use crate::services::trust::{CosignPublicKey, SignatureScheme, SignatureVerificationStatus};
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
    use p256::ecdsa::{DerSignature, SigningKey, signature::Signer};
    use p256::pkcs8::{EncodePublicKey, LineEnding};
    #[test]
    fn verify_cosign_signature_verifies_blob_bytes_with_pem_key() {
        let bytes = b"payload bytes";

        let signing_key = SigningKey::from_bytes((&[7_u8; 32]).into()).expect("create signing key");
        let public_key = signing_key
            .verifying_key()
            .to_public_key_pem(LineEnding::LF)
            .expect("encode public key");

        let signature: DerSignature = signing_key.sign(bytes);
        let signature = BASE64_STANDARD.encode(signature.to_bytes());

        let status = verify_cosign_signature(
            bytes,
            &signature,
            &[CosignPublicKey {
                id: Some("fixture".to_string()),
                key: public_key,
            }],
        );

        assert!(matches!(
            status,
            SignatureVerificationStatus::Verified {
                scheme: SignatureScheme::Cosign,
                key_id: Some(ref id),
                ..
            } if id == "fixture"
        ));
    }
}
