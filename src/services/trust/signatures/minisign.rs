use super::{MinisignPublicKey, SignatureScheme, SignatureVerificationStatus};
use minisign_verify::{PublicKey, Signature};

pub fn verify_minisign_signature(
    bytes: &[u8],
    signature_contents: &str,
    trusted_keys: &[MinisignPublicKey],
) -> SignatureVerificationStatus {
    if trusted_keys.is_empty() {
        return SignatureVerificationStatus::NoTrustedKeyMatched;
    }

    let Ok(signature) = Signature::decode(signature_contents) else {
        return SignatureVerificationStatus::InvalidSignature;
    };

    for key in trusted_keys {
        let Ok(public_key) = PublicKey::from_base64(&key.key) else {
            continue;
        };

        if public_key.verify(bytes, &signature, false).is_ok() {
            return SignatureVerificationStatus::Verified {
                scheme: SignatureScheme::Minisign,
                key_id: key.id.clone(),
                signature_asset: String::new(),
            };
        }
    }

    SignatureVerificationStatus::NoTrustedKeyMatched
}
