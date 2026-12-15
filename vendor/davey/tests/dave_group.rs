//! The life of a DAVE group with this `davey` and its MLS stack: an
//! external sender (Discord's part) proposes members, one member commits, the
//! others join or apply the commit, and media crosses between all of them.

use std::num::NonZeroU16;

use davey::{DaveSession, MediaType, ProposalsOperationType};
use openmls::prelude::tls_codec::DeserializeBytes;
use openmls::prelude::tls_codec::{Serialize, VLBytes};
use openmls::prelude::{
    BasicCredential, Ciphersuite, ExternalProposal, ExternalSender, GroupEpoch, GroupId,
    KeyPackageIn, ProtocolVersion, SenderExtensionIndex,
};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use openmls_traits::OpenMlsProvider;

const CHANNEL: u64 = 42;
const SUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256;
/// An Opus frame is opaque to the encryption; any bytes of its size do.
const FRAME: &[u8] = &[0x78, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

struct Server {
    provider: OpenMlsRustCrypto,
    signer: SignatureKeyPair,
}

impl Server {
    fn new() -> Self {
        Self {
            provider: OpenMlsRustCrypto::default(),
            signer: SignatureKeyPair::new(SUITE.signature_algorithm()).unwrap(),
        }
    }

    fn external_sender(&self) -> Vec<u8> {
        ExternalSender::new(
            self.signer.public().into(),
            BasicCredential::new(b"server".to_vec()).into(),
        )
        .tls_serialize_detached()
        .unwrap()
    }

    /// An `Add` proposal for `joiner`, framed as the gateway sends it.
    fn propose(&self, joiner: &mut DaveSession, epoch: u64) -> Vec<u8> {
        let bytes = joiner.create_key_package().unwrap();
        let key_package = KeyPackageIn::tls_deserialize_exact_bytes(&bytes)
            .unwrap()
            .validate(self.provider.crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let message = ExternalProposal::new_add::<OpenMlsRustCrypto>(
            key_package,
            GroupId::from_slice(&CHANNEL.to_be_bytes()),
            GroupEpoch::from(epoch),
            &self.signer,
            SenderExtensionIndex::new(0),
        )
        .unwrap()
        .tls_serialize_detached()
        .unwrap();
        VLBytes::new(message).tls_serialize_detached().unwrap()
    }
}

fn session(server: &Server, user: u64) -> DaveSession {
    let version = NonZeroU16::new(davey::DAVE_PROTOCOL_VERSION).unwrap();
    let mut session = DaveSession::new(version, user, CHANNEL, None).unwrap();
    session
        .set_external_sender(&server.external_sender())
        .unwrap();
    session
}

fn crosses(from: &mut DaveSession, to: &mut DaveSession) {
    let sender = from.user_id();
    let packet = from.encrypt_opus(FRAME).unwrap().into_owned();
    assert_ne!(packet, FRAME);
    assert_eq!(
        to.decrypt(sender, MediaType::AUDIO, &packet).unwrap(),
        FRAME
    );
}

#[test]
fn members_join_and_exchange_media_across_epochs() {
    let server = Server::new();
    let mut first = session(&server, 1);
    let mut second = session(&server, 2);

    let proposals = server.propose(&mut second, 0);
    let output = first
        .process_proposals(ProposalsOperationType::APPEND, &proposals, Some(&[2]))
        .unwrap()
        .expect("a commit");
    // The committer gets its own commit back from the gateway.
    first.process_commit(&output.commit).unwrap();
    second
        .process_welcome(&output.welcome.expect("a welcome"))
        .unwrap();
    crosses(&mut first, &mut second);
    crosses(&mut second, &mut first);
    assert_eq!(first.voice_privacy_code(), second.voice_privacy_code());

    // A second member applies someone else's commit.
    let mut third = session(&server, 3);
    let epoch = first.epoch().unwrap().as_u64();
    let proposals = server.propose(&mut third, epoch);
    let output = first
        .process_proposals(ProposalsOperationType::APPEND, &proposals, Some(&[3]))
        .unwrap()
        .expect("a commit");
    second
        .process_proposals(ProposalsOperationType::APPEND, &proposals, Some(&[3]))
        .unwrap();
    first.process_commit(&output.commit).unwrap();
    second.process_commit(&output.commit).unwrap();
    third
        .process_welcome(&output.welcome.expect("a welcome"))
        .unwrap();
    crosses(&mut first, &mut third);
    crosses(&mut third, &mut second);
    crosses(&mut second, &mut first);
    assert_eq!(second.voice_privacy_code(), third.voice_privacy_code());
}

/// Two members in an established group, ready to exchange media.
fn pair(server: &Server) -> (DaveSession, DaveSession) {
    let mut first = session(server, 1);
    let mut second = session(server, 2);
    let proposals = server.propose(&mut second, 0);
    let output = first
        .process_proposals(ProposalsOperationType::APPEND, &proposals, Some(&[2]))
        .unwrap()
        .expect("a commit");
    first.process_commit(&output.commit).unwrap();
    second
        .process_welcome(&output.welcome.expect("a welcome"))
        .unwrap();
    (first, second)
}

#[test]
fn reset_forgets_the_old_epoch_keys() {
    let server = Server::new();
    let (mut first, mut second) = pair(&server);
    crosses(&mut first, &mut second);

    // A downgrade to transport-only encryption resets the session. Until a new
    // group exists, nothing may be encrypted with the keys of the one that ended.
    first.reset().unwrap();
    assert!(!first.is_ready());
    assert!(first.encrypt_opus(FRAME).is_err());
    assert!(first.voice_privacy_code().is_none());
    let packet = second.encrypt_opus(FRAME).unwrap().into_owned();
    assert!(matches!(
        first.decrypt(2, MediaType::AUDIO, &packet),
        Err(davey::errors::DecryptError::NoDecryptorForUser)
    ));
}
