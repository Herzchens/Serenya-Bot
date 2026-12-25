//! The life of a DAVE group with the vendored `davey` and its MLS stack: an
//! external sender (Discord's part) proposes members, one member commits, the
//! others join or apply the commit, and media crosses between all of them.

use std::num::NonZeroU16;

use davey::provider::{Provider, SessionKey};
use davey::{DaveSession, MediaType, ProposalsOperationType, SigningKeyPair};
use openmls::prelude::tls_codec::DeserializeBytes;
use openmls::prelude::tls_codec::{Serialize, VLBytes};
use openmls::prelude::{
    BasicCredential, ExternalProposal, ExternalSender, GroupEpoch, GroupId, KeyPackageIn,
    OpenMlsProvider, ProtocolVersion, SenderExtensionIndex,
};

const CHANNEL: u64 = 42;
/// An Opus frame is opaque to the encryption; any bytes of its size do.
const FRAME: &[u8] = &[0x78, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

struct Server {
    provider: Provider,
    signer: SessionKey,
}

impl Server {
    fn new() -> Self {
        Self {
            provider: Provider::default(),
            signer: SigningKeyPair::generate().into(),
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
        let message = ExternalProposal::new_add::<Provider>(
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
    // The music stopped for a moment whenever somebody joined: the second member
    // does not have the new key yet.
    crosses(&mut first, &mut second);
    second.process_commit(&output.commit).unwrap();
    crosses(&mut first, &mut second);
    third
        .process_welcome(&output.welcome.expect("a welcome"))
        .unwrap();
    let epoch = first.epoch().unwrap().as_u64();
    first.send_in_epoch(epoch);
    second.send_in_epoch(epoch);
    crosses(&mut first, &mut third);
    crosses(&mut third, &mut second);
    crosses(&mut second, &mut first);
    assert_eq!(second.voice_privacy_code(), third.voice_privacy_code());
}
