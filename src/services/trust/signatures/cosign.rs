use super::{CosignPublicKey, SignatureScheme, SignatureVerificationStatus};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use p256::{
    ecdsa::{DerSignature, VerifyingKey, signature::Verifier},
    pkcs8::DecodePublicKey,
};

pub fn verify_cosign_signature(
    bytes: &[u8],
    signature_contents: &str,
    trusted_keys: &[CosignPublicKey],
) -> SignatureVerificationStatus {
    if trusted_keys.is_empty() {
        return SignatureVerificationStatus::NoTrustedKeyMatched;
    }

    let encoded = signature_contents.trim();
    let Ok(decoded) = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD.decode(encoded.replace(['\r', '\n'], "")))
    else {
        return SignatureVerificationStatus::InvalidSignature;
    };

    let Ok(signature) = DerSignature::from_bytes(&decoded) else {
        return SignatureVerificationStatus::InvalidSignature;
    };

    for key in trusted_keys {
        let Ok(verification_key) = VerifyingKey::from_public_key_pem(key.key.trim()) else {
            continue;
        };

        if verification_key.verify(bytes, &signature).is_ok() {
            return SignatureVerificationStatus::Verified {
                scheme: SignatureScheme::Cosign,
                key_id: key.id.clone(),
                signature_asset: String::new(),
            };
        }
    }

    // A detached Cosign signature carries no key ID to distinguish a missing signer
    // from verification failure against the configured keys.
    SignatureVerificationStatus::InvalidSignature
}

#[cfg(test)]
mod tests {
    use super::verify_cosign_signature;
    use crate::services::trust::{CosignPublicKey, SignatureScheme, SignatureVerificationStatus};

    #[test]
    fn verifies_detached_signature_generated_by_cosign() {
        let bytes = b"payload bytes";
        // Cosign v3.1.7 generate-key-pair defaults, with sign-blob's detached output.
        let public_key = concat!(
            "-----BEGIN PUBLIC KEY-----\n",
            "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEF3gddF9QrnM9st/djIzvtd7uZEOt\n",
            "DMX2n11h09NBb6eswtk6j7qjcg6P35307hVavmG17M6yMP0DlsIKXYvdqw==\n",
            "-----END PUBLIC KEY-----\n",
        );

        let signature = "MEUCIQCtr9YZ+aKk5MuN8hW3ejklyZjLZaYYuJLP3f4FXeMYZwIgQnk0GqQjHTkk+M7E3npw2HWvEI7ZbV6RS7YLvI9Cmo0=\n";

        let keys = [CosignPublicKey {
            id: Some("fixture".to_string()),
            key: public_key.into(),
        }];

        let (first, second) = signature.split_at(48);
        for line_break in ["", "\n", "\r\n"] {
            let signature = format!("{first}{line_break}{second}");
            assert!(matches!(
                verify_cosign_signature(bytes, &signature, &keys),
                SignatureVerificationStatus::Verified {
                    scheme: SignatureScheme::Cosign,
                    key_id: Some(ref id),
                    ..
                } if id == "fixture"
            ));
        }

        assert!(matches!(
            verify_cosign_signature(b"modified payload", signature, &keys),
            SignatureVerificationStatus::InvalidSignature
        ));
    }
}
