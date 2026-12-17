use aes_gcm::{
  AesGcm, Error, KeyInit,
  aead::AeadInOut,
  aes::{
    Aes128,
    cipher::{
      InvalidLength,
      consts::{U8, U12},
    },
  },
};

type Aes128GcmModified = AesGcm<Aes128, U12, U8>;

pub struct AeadCipher {
  key: Aes128GcmModified,
}

impl AeadCipher {
  pub fn new(key: &[u8]) -> Result<Self, InvalidLength> {
    Ok(Self {
      key: Aes128GcmModified::new_from_slice(key)?,
    })
  }

  pub fn encrypt(
    &mut self,
    buffer: &mut [u8],
    nonce: &[u8],
    aad: &[u8],
  ) -> Result<[u8; 8], Error> {
    let nonce = nonce.try_into().map_err(|_| Error)?;
    self
      .key
      .encrypt_inout_detached(nonce, aad, buffer.into())
      .map(Into::into)
  }

  pub fn decrypt(
    &mut self,
    buffer: &mut [u8],
    nonce: &[u8],
    aad: &[u8],
    tag: &[u8],
  ) -> Result<(), Error> {
    let nonce = nonce.try_into().map_err(|_| Error)?;
    let tag = tag.try_into().map_err(|_| Error)?;
    self
      .key
      .decrypt_inout_detached(nonce, aad, buffer.into(), tag)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  // Made with OpenSSL, for a key of sevens.
  const NONCE: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4];
  const SEALED: [u8; 8] = [0xff, 0xa3, 0x9e, 0xf5, 0x41, 0x29, 0xa3, 0xe2];
  const TAG: [u8; 8] = [0xb7, 0x01, 0x6d, 0xed, 0x4f, 0xad, 0x37, 0xb1];

  #[test]
  fn frames_match_another_implementation() {
    let mut cipher = AeadCipher::new(&[7; 16]).unwrap();
    let mut frame = [1, 2, 3, 4, 5, 6, 7, 8];
    let tag = cipher.encrypt(&mut frame, &NONCE, &[9; 3]).unwrap();
    assert_eq!((frame, tag), (SEALED, TAG));
    cipher.decrypt(&mut frame, &NONCE, &[9; 3], &TAG).unwrap();
    assert_eq!(frame, [1, 2, 3, 4, 5, 6, 7, 8]);
  }

  #[test]
  fn changed_or_malformed_frames_are_refused() {
    let mut cipher = AeadCipher::new(&[7; 16]).unwrap();
    for (nonce, aad, tag) in [
      (&NONCE[..], &[8; 3], &TAG[..]),
      (&NONCE[..], &[9; 3], &[0; 8][..]),
      (&NONCE[..], &[9; 3], &TAG[..7]),
      (&NONCE[..11], &[9; 3], &TAG[..]),
    ] {
      let mut frame = SEALED;
      assert!(cipher.decrypt(&mut frame, nonce, aad, tag).is_err());
      assert_eq!(frame, SEALED);
    }
  }
}
