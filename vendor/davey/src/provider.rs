//! The cryptography MLS asks for, in the one ciphersuite DAVE uses:
//! `MLS_128_DHKEMP256_AES128GCM_SHA256_P256`. Anything else is refused.
//!
//! The primitives are those of RustCrypto. HPKE ([RFC 9180]) is written out for
//! its base mode with DHKEM(P-256, HKDF-SHA256), HKDF-SHA256 and AES-128-GCM.
//!
//! [RFC 9180]: https://www.rfc-editor.org/rfc/rfc9180

use aes_gcm::{
  Aes128Gcm,
  aead::{Aead, Payload},
};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use openmls::prelude::tls_codec::SecretVLBytes;
use openmls_memory_storage::MemoryStorage;
use openmls_traits::{
  OpenMlsProvider,
  crypto::OpenMlsCrypto,
  random::OpenMlsRand,
  signatures::{Signer, SignerError},
  types::{
    AeadType, Ciphersuite, CryptoError, ExporterSecret, HashType, HpkeAeadType, HpkeCiphertext,
    HpkeConfig, HpkeKdfType, HpkeKemType, HpkeKeyPair, KemOutput, SignatureScheme,
  },
};
use p256::{
  PublicKey, SecretKey,
  ecdsa::{
    Signature, SigningKey, VerifyingKey,
    signature::{Signer as _, Verifier},
  },
  elliptic_curve::sec1::ToSec1Point,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::SigningKeyPair;

const CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256;
const KEM_SUITE: &[u8] = b"KEM\x00\x10";
const HPKE_SUITE: &[u8] = b"HPKE\x00\x10\x00\x01\x00\x01";

/// What a session hands to MLS: its cryptography, randomness and storage.
#[derive(Default)]
pub struct Provider {
  crypto: Crypto,
  storage: MemoryStorage,
}

impl OpenMlsProvider for Provider {
  type CryptoProvider = Crypto;
  type RandProvider = Crypto;
  type StorageProvider = MemoryStorage;

  fn storage(&self) -> &MemoryStorage {
    &self.storage
  }

  fn crypto(&self) -> &Crypto {
    &self.crypto
  }

  fn rand(&self) -> &Crypto {
    &self.crypto
  }
}

/// The key a member signs with.
pub struct SessionKey {
  private: Zeroizing<Vec<u8>>,
  public: Vec<u8>,
}

impl SessionKey {
  pub fn public(&self) -> &[u8] {
    &self.public
  }
}

impl From<SigningKeyPair> for SessionKey {
  fn from(pair: SigningKeyPair) -> Self {
    Self {
      private: Zeroizing::new(pair.private),
      public: pair.public,
    }
  }
}

impl Signer for SessionKey {
  fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
    sign(&self.private, payload).map_err(SignerError::CryptoError)
  }

  fn signature_scheme(&self) -> SignatureScheme {
    CIPHERSUITE.signature_algorithm()
  }
}

#[derive(Default)]
pub struct Crypto;

impl OpenMlsRand for Crypto {
  type Error = getrandom::Error;

  fn random_array<const N: usize>(&self) -> Result<[u8; N], Self::Error> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
  }

  fn random_vec(&self, len: usize) -> Result<Vec<u8>, Self::Error> {
    let mut bytes = vec![0; len];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
  }
}

impl OpenMlsCrypto for Crypto {
  fn supports(&self, ciphersuite: Ciphersuite) -> Result<(), CryptoError> {
    if ciphersuite == CIPHERSUITE {
      Ok(())
    } else {
      Err(CryptoError::UnsupportedCiphersuite)
    }
  }

  fn supported_ciphersuites(&self) -> Vec<Ciphersuite> {
    vec![CIPHERSUITE]
  }

  fn hkdf_extract(
    &self,
    hash_type: HashType,
    salt: &[u8],
    ikm: &[u8],
  ) -> Result<SecretVLBytes, CryptoError> {
    only_sha256(hash_type)?;
    Ok(extract(salt, &[ikm]).as_slice().into())
  }

  fn hmac(
    &self,
    hash_type: HashType,
    key: &[u8],
    message: &[u8],
  ) -> Result<SecretVLBytes, CryptoError> {
    only_sha256(hash_type)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| CryptoError::InvalidLength)?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().as_slice().into())
  }

  fn hkdf_expand(
    &self,
    hash_type: HashType,
    prk: &[u8],
    info: &[u8],
    okm_len: usize,
  ) -> Result<SecretVLBytes, CryptoError> {
    only_sha256(hash_type)?;
    Ok(expand(prk, &[info], okm_len)?.as_slice().into())
  }

  fn hash(&self, hash_type: HashType, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    only_sha256(hash_type)?;
    Ok(Sha256::digest(data).to_vec())
  }

  fn aead_encrypt(
    &self,
    alg: AeadType,
    key: &[u8],
    data: &[u8],
    nonce: &[u8],
    aad: &[u8],
  ) -> Result<Vec<u8>, CryptoError> {
    only_aes128(alg)?;
    seal(key, nonce, aad, data)
  }

  fn aead_decrypt(
    &self,
    alg: AeadType,
    key: &[u8],
    ct_tag: &[u8],
    nonce: &[u8],
    aad: &[u8],
  ) -> Result<Vec<u8>, CryptoError> {
    only_aes128(alg)?;
    open(key, nonce, aad, ct_tag)
  }

  fn signature_key_gen(&self, alg: SignatureScheme) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
    only_p256(alg)?;
    let pair = SigningKeyPair::generate();
    Ok((pair.private, pair.public))
  }

  fn verify_signature(
    &self,
    alg: SignatureScheme,
    data: &[u8],
    pk: &[u8],
    signature: &[u8],
  ) -> Result<(), CryptoError> {
    only_p256(alg)?;
    let key = VerifyingKey::from_sec1_bytes(pk).map_err(|_| CryptoError::CryptoLibraryError)?;
    let signature = Signature::from_der(signature).map_err(|_| CryptoError::InvalidSignature)?;
    key
      .verify(data, &signature)
      .map_err(|_| CryptoError::InvalidSignature)
  }

  fn sign(&self, alg: SignatureScheme, data: &[u8], key: &[u8]) -> Result<Vec<u8>, CryptoError> {
    only_p256(alg)?;
    sign(key, data)
  }

  fn hpke_seal(
    &self,
    config: HpkeConfig,
    pk_r: &[u8],
    info: &[u8],
    aad: &[u8],
    ptxt: &[u8],
  ) -> Result<HpkeCiphertext, CryptoError> {
    only_dave(&config)?;
    let (enc, shared) = encapsulate(pk_r, &*random_ikm()?)?;
    let context = Context::new(&shared, info)?;
    Ok(HpkeCiphertext {
      kem_output: enc.into(),
      ciphertext: seal(&context.key, &context.nonce, aad, ptxt)?.into(),
    })
  }

  fn hpke_open(
    &self,
    config: HpkeConfig,
    input: &HpkeCiphertext,
    sk_r: &[u8],
    info: &[u8],
    aad: &[u8],
  ) -> Result<Vec<u8>, CryptoError> {
    only_dave(&config)?;
    decapsulate(input.kem_output.as_slice(), sk_r)
      .and_then(|shared| Context::new(&shared, info))
      .and_then(|context| {
        open(
          &context.key,
          &context.nonce,
          aad,
          input.ciphertext.as_slice(),
        )
      })
      .map_err(|_| CryptoError::HpkeDecryptionError)
  }

  fn hpke_setup_sender_and_export(
    &self,
    config: HpkeConfig,
    pk_r: &[u8],
    info: &[u8],
    exporter_context: &[u8],
    exporter_length: usize,
  ) -> Result<(KemOutput, ExporterSecret), CryptoError> {
    only_dave(&config)?;
    let (enc, shared) =
      encapsulate(pk_r, &*random_ikm()?).map_err(|_| CryptoError::SenderSetupError)?;
    let secret = Context::new(&shared, info)?.export(exporter_context, exporter_length)?;
    Ok((enc, secret))
  }

  fn hpke_setup_receiver_and_export(
    &self,
    config: HpkeConfig,
    enc: &[u8],
    sk_r: &[u8],
    info: &[u8],
    exporter_context: &[u8],
    exporter_length: usize,
  ) -> Result<ExporterSecret, CryptoError> {
    only_dave(&config)?;
    let shared = decapsulate(enc, sk_r).map_err(|_| CryptoError::ReceiverSetupError)?;
    Context::new(&shared, info)?.export(exporter_context, exporter_length)
  }

  fn derive_hpke_keypair(
    &self,
    config: HpkeConfig,
    ikm: &[u8],
  ) -> Result<HpkeKeyPair, CryptoError> {
    only_dave(&config)?;
    let secret = derive_key(ikm)?;
    Ok(HpkeKeyPair {
      private: Zeroizing::new(secret.to_bytes()).as_slice().into(),
      public: encode(&secret.public_key()),
    })
  }
}

fn only_sha256(hash_type: HashType) -> Result<(), CryptoError> {
  match hash_type {
    HashType::Sha2_256 => Ok(()),
    _ => Err(CryptoError::UnsupportedHashAlgorithm),
  }
}

fn only_aes128(alg: AeadType) -> Result<(), CryptoError> {
  match alg {
    AeadType::Aes128Gcm => Ok(()),
    _ => Err(CryptoError::UnsupportedAeadAlgorithm),
  }
}

fn only_p256(alg: SignatureScheme) -> Result<(), CryptoError> {
  match alg {
    SignatureScheme::ECDSA_SECP256R1_SHA256 => Ok(()),
    _ => Err(CryptoError::UnsupportedSignatureScheme),
  }
}

fn only_dave(config: &HpkeConfig) -> Result<(), CryptoError> {
  match config {
    HpkeConfig(HpkeKemType::DhKemP256, HpkeKdfType::HkdfSha256, HpkeAeadType::AesGcm128) => Ok(()),
    _ => Err(CryptoError::UnsupportedCiphersuite),
  }
}

fn sign(key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
  let key = key.try_into().map_err(|_| CryptoError::InvalidLength)?;
  let key = SigningKey::from_bytes(key).map_err(|_| CryptoError::CryptoLibraryError)?;
  let signature: Signature = key.sign(data);
  Ok(signature.to_der().as_bytes().to_vec())
}

fn seal(key: &[u8], nonce: &[u8], aad: &[u8], msg: &[u8]) -> Result<Vec<u8>, CryptoError> {
  let cipher = Aes128Gcm::new_from_slice(key).map_err(|_| CryptoError::CryptoLibraryError)?;
  let nonce = nonce.try_into().map_err(|_| CryptoError::InvalidLength)?;
  cipher
    .encrypt(nonce, Payload { msg, aad })
    .map_err(|_| CryptoError::CryptoLibraryError)
}

fn open(key: &[u8], nonce: &[u8], aad: &[u8], msg: &[u8]) -> Result<Vec<u8>, CryptoError> {
  let cipher = Aes128Gcm::new_from_slice(key).map_err(|_| CryptoError::CryptoLibraryError)?;
  let nonce = nonce.try_into().map_err(|_| CryptoError::InvalidLength)?;
  cipher
    .decrypt(nonce, Payload { msg, aad })
    .map_err(|_| CryptoError::AeadDecryptionError)
}

type Secret = Zeroizing<[u8; 32]>;

fn extract(salt: &[u8], ikm: &[&[u8]]) -> Secret {
  let mut hkdf = hkdf::HkdfExtract::<Sha256>::new(Some(salt));
  for part in ikm {
    hkdf.input_ikm(part);
  }
  Zeroizing::new(hkdf.finalize().0.into())
}

fn expand(prk: &[u8], info: &[&[u8]], len: usize) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
  let mut okm = Zeroizing::new(vec![0; len]);
  Hkdf::<Sha256>::from_prk(prk)
    .map_err(|_| CryptoError::HkdfOutputLengthInvalid)?
    .expand_multi_info(info, &mut okm)
    .map_err(|_| CryptoError::HkdfOutputLengthInvalid)?;
  Ok(okm)
}

fn labeled_extract(suite: &[u8], salt: &[u8], label: &str, ikm: &[u8]) -> Secret {
  extract(salt, &[b"HPKE-v1", suite, label.as_bytes(), ikm])
}

fn labeled_expand(
  suite: &[u8],
  prk: &[u8],
  label: &str,
  info: &[&[u8]],
  len: usize,
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
  let size = u16::try_from(len).map_err(|_| CryptoError::HkdfOutputLengthInvalid)?;
  let size = size.to_be_bytes();
  let mut parts: Vec<&[u8]> = vec![&size, b"HPKE-v1", suite, label.as_bytes()];
  parts.extend_from_slice(info);
  expand(prk, &parts, len)
}

fn encode(key: &PublicKey) -> Vec<u8> {
  key.to_sec1_point(false).as_bytes().to_vec()
}

/// `DeriveKeyPair` of section 7.1.3.
fn derive_key(ikm: &[u8]) -> Result<SecretKey, CryptoError> {
  let prk = labeled_extract(KEM_SUITE, b"", "dkp_prk", ikm);
  for counter in 0..=u8::MAX {
    let candidate = labeled_expand(KEM_SUITE, &*prk, "candidate", &[&[counter]], 32)?;
    // Fails for zero and for what is not below the order of the curve.
    if let Ok(key) = SecretKey::from_slice(&candidate) {
      return Ok(key);
    }
  }
  Err(CryptoError::CryptoLibraryError)
}

fn random_ikm() -> Result<Secret, CryptoError> {
  let mut ikm = Zeroizing::new([0; 32]);
  getrandom::fill(&mut *ikm).map_err(|_| CryptoError::InsufficientRandomness)?;
  Ok(ikm)
}

/// `ExtractAndExpand` of section 4.1.
fn shared_secret(
  own: &SecretKey,
  other: &PublicKey,
  enc: &[u8],
  receiver: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
  let dh = own.diffie_hellman(other);
  let prk = labeled_extract(KEM_SUITE, b"", "eae_prk", dh.raw_secret_bytes());
  labeled_expand(KEM_SUITE, &*prk, "shared_secret", &[enc, receiver], 32)
}

/// `Encap` with the ephemeral key that `ikm` gives.
fn encapsulate(pk_r: &[u8], ikm: &[u8]) -> Result<(Vec<u8>, Zeroizing<Vec<u8>>), CryptoError> {
  let receiver = PublicKey::from_sec1_bytes(pk_r).map_err(|_| CryptoError::CryptoLibraryError)?;
  let ephemeral = derive_key(ikm)?;
  let enc = encode(&ephemeral.public_key());
  let shared = shared_secret(&ephemeral, &receiver, &enc, &encode(&receiver))?;
  Ok((enc, shared))
}

fn decapsulate(enc: &[u8], sk_r: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
  let secret = SecretKey::from_slice(sk_r).map_err(|_| CryptoError::CryptoLibraryError)?;
  let ephemeral = PublicKey::from_sec1_bytes(enc).map_err(|_| CryptoError::CryptoLibraryError)?;
  shared_secret(&secret, &ephemeral, enc, &encode(&secret.public_key()))
}

/// What the key schedule of section 5.1 gives for the base mode. It seals or
/// opens one message, so the base nonce is the nonce.
struct Context {
  key: Zeroizing<Vec<u8>>,
  nonce: Zeroizing<Vec<u8>>,
  exporter: Zeroizing<Vec<u8>>,
}

impl Context {
  fn new(shared: &[u8], info: &[u8]) -> Result<Self, CryptoError> {
    let psk_id_hash = labeled_extract(HPKE_SUITE, b"", "psk_id_hash", b"");
    let info_hash = labeled_extract(HPKE_SUITE, b"", "info_hash", info);
    let context: [&[u8]; 3] = [&[0], &*psk_id_hash, &*info_hash];
    let secret = labeled_extract(HPKE_SUITE, shared, "secret", b"");
    let derive = |label, len| labeled_expand(HPKE_SUITE, &*secret, label, &context, len);
    Ok(Self {
      key: derive("key", 16)?,
      nonce: derive("base_nonce", 12)?,
      exporter: derive("exp", 32)?,
    })
  }

  fn export(&self, context: &[u8], len: usize) -> Result<ExporterSecret, CryptoError> {
    let secret = labeled_expand(HPKE_SUITE, &self.exporter, "sec", &[context], len)?;
    Ok(secret.to_vec().into())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use openmls_rust_crypto::OpenMlsRustCrypto;

  const CONFIG: HpkeConfig = HpkeConfig(
    HpkeKemType::DhKemP256,
    HpkeKdfType::HkdfSha256,
    HpkeAeadType::AesGcm128,
  );

  fn hex(text: &str) -> Vec<u8> {
    text
      .as_bytes()
      .chunks(2)
      .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
      .collect()
  }

  /// RFC 9180, appendix A.3.1.
  #[test]
  fn hpke_gives_the_published_values() {
    let info = hex("4f6465206f6e2061204772656369616e2055726e");
    let ikm_e = hex("4270e54ffd08d79d5928020af4686d8f6b7d35dbe470265f1f5aa22816ce860e");
    let ikm_r = hex("668b37171f1072f3cf12ea8a236a45df23fc13b82af3609ad1e354f6ef817550");
    let pk_r = hex(
      "04fe8c19ce0905191ebc298a9245792531f26f0cece2460639e8bc39cb7f706a826a779b4cf969b8a0e539c7f62fb3d30ad6aa8f80e30f1d128aafd68a2ce72ea0",
    );
    let sk_r = hex("f3ce7fdae57e1a310d87f1ebbde6f328be0a99cdbcadf4d6589cf29de4b8ffd2");
    let enc = hex(
      "04a92719c6195d5085104f469a8b9814d5838ff72b60501e2c4466e5e67b325ac98536d7b61a1af4b78e5b7f951c0900be863c403ce65c9bfcb9382657222d18c4",
    );
    let aad = hex("436f756e742d30");
    let plain = hex("4265617574792069732074727574682c20747275746820626561757479");
    let sealed = hex(
      "5ad590bb8baa577f8619db35a36311226a896e7342a6d836d8b7bcd2f20b6c7f9076ac232e3ab2523f39513434",
    );

    let crypto = Crypto;
    let pair = crypto.derive_hpke_keypair(CONFIG, &ikm_r).unwrap();
    assert_eq!((&*pair.private, &pair.public), (&sk_r[..], &pk_r));

    let (made, shared) = encapsulate(&pk_r, &ikm_e).unwrap();
    assert_eq!(made, enc);
    assert_eq!(
      *shared,
      hex("c0d26aeab536609a572b07695d933b589dcf363ff9d93c93adea537aeabb8cb8")
    );
    let context = Context::new(&shared, &info).unwrap();
    assert_eq!(*context.key, hex("868c066ef58aae6dc589b6cfdd18f97e"));
    assert_eq!(*context.nonce, hex("4e0bc5018beba4bf004cca59"));
    assert_eq!(
      seal(&context.key, &context.nonce, &aad, &plain).unwrap(),
      sealed
    );
    assert_eq!(
      *context.export(b"TestContext", 32).unwrap(),
      hex("d8f1ea7942adbba7412c6d431c62d01371ea476b823eb697e1f6e6cae1dab85a")
    );

    let input = HpkeCiphertext {
      kem_output: enc.into(),
      ciphertext: sealed.into(),
    };
    assert_eq!(
      crypto.hpke_open(CONFIG, &input, &sk_r, &info, &aad),
      Ok(plain)
    );
  }

  #[test]
  fn agrees_with_the_provider_of_openmls() {
    let ours = Crypto;
    let theirs = OpenMlsRustCrypto::default();
    let theirs = theirs.crypto();
    for round in 0..32usize {
      let ikm = ours.random_vec(32).unwrap();
      let data = ours.random_vec(round * 7).unwrap();
      let info = ours.random_vec(round).unwrap();

      let pair = ours.derive_hpke_keypair(CONFIG, &ikm).unwrap();
      let same = theirs.derive_hpke_keypair(CONFIG, &ikm).unwrap();
      assert_eq!(
        (&*pair.private, &pair.public),
        (&*same.private, &same.public)
      );

      let sealed = ours
        .hpke_seal(CONFIG, &pair.public, &info, b"aad", &data)
        .unwrap();
      assert_eq!(
        theirs.hpke_open(CONFIG, &sealed, &pair.private, &info, b"aad"),
        Ok(data.clone())
      );
      let sealed = theirs
        .hpke_seal(CONFIG, &pair.public, &info, b"aad", &data)
        .unwrap();
      assert_eq!(
        ours.hpke_open(CONFIG, &sealed, &pair.private, &info, b"aad"),
        Ok(data.clone())
      );

      let (enc, sent) = ours
        .hpke_setup_sender_and_export(CONFIG, &pair.public, &info, &data, 48)
        .unwrap();
      let received = theirs
        .hpke_setup_receiver_and_export(CONFIG, &enc, &pair.private, &info, &data, 48)
        .unwrap();
      assert_eq!(*sent, *received);
      let (enc, sent) = theirs
        .hpke_setup_sender_and_export(CONFIG, &pair.public, &info, &data, 48)
        .unwrap();
      let received = ours
        .hpke_setup_receiver_and_export(CONFIG, &enc, &pair.private, &info, &data, 48)
        .unwrap();
      assert_eq!(*sent, *received);

      let hash = HashType::Sha2_256;
      assert_eq!(ours.hash(hash, &data), theirs.hash(hash, &data));
      let prk = ours.hkdf_extract(hash, &info, &data).unwrap();
      assert_eq!(
        prk.as_slice(),
        theirs.hkdf_extract(hash, &info, &data).unwrap().as_slice()
      );
      assert_eq!(
        ours
          .hkdf_expand(hash, prk.as_slice(), &info, 77)
          .unwrap()
          .as_slice(),
        theirs
          .hkdf_expand(hash, prk.as_slice(), &info, 77)
          .unwrap()
          .as_slice()
      );
      assert_eq!(
        ours.hmac(hash, &ikm, &data).unwrap().as_slice(),
        theirs.hmac(hash, &ikm, &data).unwrap().as_slice()
      );

      let aead = AeadType::Aes128Gcm;
      let (key, nonce) = (&ikm[..16], &ikm[..12]);
      let sealed = ours.aead_encrypt(aead, key, &data, nonce, &info);
      assert_eq!(sealed, theirs.aead_encrypt(aead, key, &data, nonce, &info));
      assert_eq!(
        ours.aead_decrypt(aead, key, &sealed.unwrap(), nonce, &info),
        Ok(data.clone())
      );

      let scheme = SignatureScheme::ECDSA_SECP256R1_SHA256;
      let (private, public) = ours.signature_key_gen(scheme).unwrap();
      let signature = ours.sign(scheme, &data, &private).unwrap();
      theirs
        .verify_signature(scheme, &data, &public, &signature)
        .unwrap();
      let signature = theirs.sign(scheme, &data, &private).unwrap();
      ours
        .verify_signature(scheme, &data, &public, &signature)
        .unwrap();
    }
  }

  #[test]
  fn refuses_what_was_changed_on_the_way() {
    let crypto = Crypto;
    let pair = crypto.derive_hpke_keypair(CONFIG, &[7; 32]).unwrap();
    let sealed = crypto
      .hpke_seal(CONFIG, &pair.public, b"info", b"aad", b"secret")
      .unwrap();
    let opened = |sealed: &HpkeCiphertext, info: &[u8], aad: &[u8]| {
      crypto.hpke_open(CONFIG, sealed, &pair.private, info, aad)
    };
    assert_eq!(opened(&sealed, b"info", b"aad").unwrap(), b"secret");
    let failed = Err(CryptoError::HpkeDecryptionError);
    assert_eq!(opened(&sealed, b"other", b"aad"), failed);
    assert_eq!(opened(&sealed, b"info", b"other"), failed);
    for at in [0, 20, 64] {
      let mut enc = sealed.kem_output.as_slice().to_vec();
      enc[at] ^= 1;
      let changed = HpkeCiphertext {
        kem_output: enc.into(),
        ciphertext: sealed.ciphertext.clone(),
      };
      assert_eq!(opened(&changed, b"info", b"aad"), failed);
    }
    for length in [0, 15, 21] {
      let cut = HpkeCiphertext {
        kem_output: sealed.kem_output.clone(),
        ciphertext: sealed.ciphertext.as_slice()[..length].into(),
      };
      assert_eq!(opened(&cut, b"info", b"aad"), failed);
    }

    let scheme = SignatureScheme::ECDSA_SECP256R1_SHA256;
    let (private, public) = crypto.signature_key_gen(scheme).unwrap();
    let signature = crypto.sign(scheme, b"data", &private).unwrap();
    assert_eq!(
      crypto.verify_signature(scheme, b"date", &public, &signature),
      Err(CryptoError::InvalidSignature)
    );
    assert_eq!(
      crypto.sign(scheme, b"data", &private[1..]),
      Err(CryptoError::InvalidLength)
    );
  }

  #[test]
  fn refuses_other_ciphersuites() {
    let crypto = Crypto;
    assert_eq!(crypto.supported_ciphersuites(), [CIPHERSUITE]);
    assert_eq!(
      crypto.supports(Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519),
      Err(CryptoError::UnsupportedCiphersuite)
    );
    let export_only = HpkeConfig(
      HpkeKemType::DhKemP256,
      HpkeKdfType::HkdfSha256,
      HpkeAeadType::Export,
    );
    assert!(crypto.hpke_seal(export_only, &[], b"", b"", b"").is_err());
    assert_eq!(
      crypto.hash(HashType::Sha2_512, b""),
      Err(CryptoError::UnsupportedHashAlgorithm)
    );
  }
}
