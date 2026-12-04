use p256::ecdsa::SigningKey;
use p256::elliptic_curve::Generate;

/// A signing key pair. This is needed if you want to pass your own key pair or store the key pair for later.
#[derive(Clone, PartialEq, Eq)]
pub struct SigningKeyPair {
  pub private: Vec<u8>,
  pub public: Vec<u8>,
}

impl SigningKeyPair {
  /// Generate a signing key pair.
  pub fn generate() -> Self {
    let signing_key = SigningKey::generate();

    SigningKeyPair {
      private: signing_key.to_bytes().to_vec(),
      public: signing_key
        .verifying_key()
        .to_sec1_point(false)
        .as_bytes()
        .to_vec(),
    }
  }
}
