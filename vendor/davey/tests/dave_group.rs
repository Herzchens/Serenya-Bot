//! The life of a DAVE group with this `davey` and its MLS stack: an
//! external sender (Discord's part) proposes members, one member commits, the
//! others join or apply the commit, and media crosses between all of them.

use std::num::NonZeroU16;

use davey::{DaveSession, MediaType, ProposalsOperationType};
use openmls::prelude::tls_codec::DeserializeBytes;
use openmls::prelude::tls_codec::{Serialize, VLBytes};
use openmls::prelude::{
    BasicCredential, Ciphersuite, ExternalProposal, ExternalSender, GroupEpoch, GroupId,
    KeyPackageIn, LeafNodeIndex, ProtocolVersion, SenderExtensionIndex,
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

    /// A `Remove` proposal for the member at `leaf`, framed as the gateway sends it.
    fn propose_removal(&self, leaf: LeafNodeIndex, epoch: u64) -> Vec<u8> {
        let message = ExternalProposal::new_remove::<OpenMlsRustCrypto>(
            leaf,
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
    // The music stopped for a moment whenever somebody joined: the second member
    // does not have the new key yet.
    crosses(&mut first, &mut second);
    second.process_commit(&output.commit).unwrap();
    crosses(&mut first, &mut second);
    let epoch = first.epoch().unwrap().as_u64();
    first.send_in_epoch(epoch);
    second.send_in_epoch(epoch);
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
fn a_session_that_only_sends_is_heard_and_hears_nobody() {
    let server = Server::new();
    let (mut first, mut second) = pair(&server);
    crosses(&mut second, &mut first);
    first.set_receiving(false);
    let hears = |first: &mut DaveSession, second: &mut DaveSession| {
        let packet = second.encrypt_opus(FRAME).unwrap().into_owned();
        first.decrypt(2, MediaType::AUDIO, &packet).is_ok()
    };
    assert!(!hears(&mut first, &mut second));

    // Still so in the next epoch, where every key is a new one.
    let mut third = session(&server, 3);
    let proposals = server.propose(&mut third, first.epoch().unwrap().as_u64());
    let welcome = commit(&mut first, &mut second, &proposals).expect("a welcome");
    third.process_welcome(&welcome).unwrap();
    assert!(!hears(&mut first, &mut second));
    crosses(&mut first, &mut second);
    crosses(&mut first, &mut third);
}

/// Whoever came or went, a call that rebuilt its group was silent until the new
/// one stood.
#[test]
fn a_rebuilt_group_goes_on_with_the_old_key_until_the_new_one_begins() {
    let server = Server::new();
    let (mut first, mut second) = pair(&server);
    crosses(&mut first, &mut second);
    first
        .reinit(NonZeroU16::new(1).unwrap(), 1, CHANNEL, None)
        .unwrap();
    assert!(!first.is_ready() && first.can_send());
    crosses(&mut first, &mut second);

    let mut third = session(&server, 3);
    let proposals = server.propose(&mut third, 0);
    let output = first
        .process_proposals(ProposalsOperationType::APPEND, &proposals, Some(&[3]))
        .unwrap()
        .expect("a commit");
    first.process_commit(&output.commit).unwrap();
    crosses(&mut first, &mut second);
    third
        .process_welcome(&output.welcome.expect("a welcome"))
        .unwrap();
    first.send_in_epoch(first.epoch().unwrap().as_u64());
    crosses(&mut first, &mut third);
}

#[test]
fn reset_forgets_the_old_epoch_keys() {
    let server = Server::new();
    let (mut first, mut second) = pair(&server);
    crosses(&mut first, &mut second);

    // A downgrade to transport-only encryption resets the session. Until a new
    // group exists, nothing may be encrypted with the keys of the one that ended.
    first.reset().unwrap();
    assert!(!first.is_ready() && !first.can_send());
    assert!(first.encrypt_opus(FRAME).is_err());
    assert!(first.voice_privacy_code().is_none());
    let packet = second.encrypt_opus(FRAME).unwrap().into_owned();
    assert!(matches!(
        first.decrypt(2, MediaType::AUDIO, &packet),
        Err(davey::errors::DecryptError::NoDecryptorForUser)
    ));
}

/// Applies `proposals` in both sessions, `first` committing them. Returns the
/// welcome of who joins.
fn commit(first: &mut DaveSession, second: &mut DaveSession, proposals: &[u8]) -> Option<Vec<u8>> {
    let output = first
        .process_proposals(ProposalsOperationType::APPEND, proposals, None)
        .unwrap()
        .expect("a commit");
    second
        .process_proposals(ProposalsOperationType::APPEND, proposals, None)
        .unwrap();
    first.process_commit(&output.commit).unwrap();
    second.process_commit(&output.commit).unwrap();
    let epoch = first.epoch().unwrap().as_u64();
    first.send_in_epoch(epoch);
    second.send_in_epoch(epoch);
    output.welcome
}

#[test]
fn a_group_goes_on_while_others_come_and_go() {
    let server = Server::new();
    let (mut first, mut second) = pair(&server);
    for user in 10..20 {
        let mut guest = session(&server, user);
        let epoch = first.epoch().unwrap().as_u64();
        let proposals = server.propose(&mut guest, epoch);
        let welcome = commit(&mut first, &mut second, &proposals).expect("a welcome");
        guest.process_welcome(&welcome).unwrap();
        crosses(&mut guest, &mut first);
        crosses(&mut first, &mut guest);

        let proposals = server.propose_removal(guest.own_leaf_index().unwrap(), epoch + 1);
        assert!(commit(&mut first, &mut second, &proposals).is_none());
        crosses(&mut first, &mut second);
        crosses(&mut second, &mut first);
        // Who left cannot read what is said afterwards.
        let packet = first.encrypt_opus(FRAME).unwrap().into_owned();
        assert!(guest.decrypt(1, MediaType::AUDIO, &packet).is_err());
    }
}

/// People come and go without a pause, and the packets of one member reach the
/// others late: every single one must still be readable.
#[test]
fn nothing_is_lost_while_a_crowd_comes_and_goes() {
    let rounds: u64 = std::env::var("DAVE_ROUNDS").map_or(20, |v| v.parse().unwrap());
    let server = Server::new();
    let (mut music, mut listener) = pair(&server);
    let mut late: Vec<Vec<u8>> = Vec::new();
    let (mut heard, mut slowest) = (0_u64, std::time::Duration::ZERO);
    for round in 0..rounds {
        let mut guest = session(&server, 1_000 + round);
        let epoch = music.epoch().unwrap().as_u64();
        for leaves in [false, true] {
            let proposals = if leaves {
                server.propose_removal(guest.own_leaf_index().unwrap(), epoch + 1)
            } else {
                server.propose(&mut guest, epoch)
            };
            let say = |music: &mut DaveSession, late: &mut Vec<Vec<u8>>| {
                late.push(music.encrypt_opus(FRAME).unwrap().into_owned());
            };
            say(&mut music, &mut late);
            let began = std::time::Instant::now();
            let output = listener
                .process_proposals(ProposalsOperationType::APPEND, &proposals, None)
                .unwrap()
                .expect("a commit");
            music
                .process_proposals(ProposalsOperationType::APPEND, &proposals, None)
                .unwrap();
            music.process_commit(&output.commit).unwrap();
            slowest = slowest.max(began.elapsed());
            // Whoever is slower does not have the new key yet.
            for _ in 0..5 {
                say(&mut music, &mut late);
            }
            for packet in late.drain(..3) {
                listener.decrypt(1, MediaType::AUDIO, &packet).unwrap();
                heard += 1;
            }
            listener.process_commit(&output.commit).unwrap();
            if let Some(welcome) = output.welcome {
                guest.process_welcome(&welcome).unwrap();
            }
            let now = music.epoch().unwrap().as_u64();
            music.send_in_epoch(now);
            listener.send_in_epoch(now);
            say(&mut music, &mut late);
            // Those of the old key arrive after the switch.
            for packet in late.drain(..) {
                listener.decrypt(1, MediaType::AUDIO, &packet).unwrap();
                heard += 1;
            }
            if !leaves {
                crosses(&mut music, &mut guest);
            }
        }
    }
    println!("{heard} packets over {} key changes, slowest change {slowest:?}", rounds * 2);
}

/// The music stood still for as long as it took to work out the keys, in every
/// call that shared its thread.
#[test]
fn what_is_sent_does_not_wait_for_a_key_change() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let server = Server::new();
    let (mut music, mut listener) = pair(&server);
    let (sender, over) = (music.sender(), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let playing = scope.spawn(|| {
            let (mut packets, mut waited) = (Vec::new(), Vec::new());
            while !over.load(Ordering::Relaxed) {
                let began = Instant::now();
                packets.push(sender.encrypt_opus(FRAME).unwrap().into_owned());
                waited.push(began.elapsed());
                std::thread::sleep(Duration::from_millis(1));
            }
            waited.sort();
            (packets, waited)
        });
        let began = Instant::now();
        let changes = 10_u32;
        for user in 0..changes {
            let mut guest = session(&server, 2_000 + u64::from(user));
            let proposals = server.propose(&mut guest, music.epoch().unwrap().as_u64());
            commit(&mut music, &mut listener, &proposals).expect("a welcome");
        }
        let change = began.elapsed() / changes;
        over.store(true, Ordering::Relaxed);
        let (packets, waited) = playing.join().unwrap();
        println!("a change took {change:?}, a packet {:?} at most", waited.last().unwrap());
        let long = waited.iter().filter(|w| **w > change / 4).count();
        assert!(long <= waited.len() / 100, "{long} of {} waited", waited.len());
        for packet in &packets {
            listener.decrypt(1, MediaType::AUDIO, packet).unwrap();
        }
    });
}

/// Several threads send without a pause while one key follows the other, and
/// each packet is understood. All say the same, so two that are alike were made
/// with the same key and nonce, which would give away both.
///
/// A call sends from one thread at a time. A listener refuses what comes after a
/// later packet of a new key, or after a thousand later ones, as it would a
/// replay. So half of the threads take turns and are heard, and the others get in
/// between and are only compared.
#[test]
fn every_packet_sent_during_a_storm_of_key_changes_is_heard_once() {
  use std::sync::atomic::{AtomicBool, Ordering};
  let changes: u64 = std::env::var("DAVE_ROUNDS").map_or(60, |v| v.parse().unwrap());
  let server = Server::new();
  let (mut music, mut listener) = pair(&server);
  let (over, (said, says)) = (AtomicBool::new(false), std::sync::mpsc::sync_channel(4_096));
  let (mut seen, mut keys) = (std::collections::HashSet::new(), 0);
  let turn = std::sync::Mutex::new(());
  std::thread::scope(|scope| {
    // Gone when a check fails, or the threads would wait for it forever.
    let says = says;
    let threads: Vec<_> = [true, true, false, false]
      .into_iter()
      .map(|heard| {
        let (sender, said) = (music.sender(), said.clone());
        let (over, turn) = (&over, &turn);
        scope.spawn(move || {
          let mut count = 0_usize;
          while !over.load(Ordering::Relaxed) {
            let in_turn = heard.then(|| turn.lock().unwrap());
            let packet = sender.encrypt_opus(FRAME).unwrap().into_owned();
            said.send((heard, packet)).unwrap();
            drop(in_turn);
            count += 1;
          }
          count
        })
      })
      .collect();
    let mut hear = |listener: &mut DaveSession, (heard, packet): (bool, Vec<u8>)| {
      if heard {
        listener.decrypt(1, MediaType::AUDIO, &packet).unwrap();
      }
      assert!(seen.insert(packet), "the same nonce twice");
    };
    for user in 0..changes {
      let mut guest = session(&server, 3_000 + user);
      let proposals = server.propose(&mut guest, music.epoch().unwrap().as_u64());
      commit(&mut music, &mut listener, &proposals).expect("a welcome");
      keys += 1;
      // A few are left for after the next change.
      for packet in says.try_iter().take(2_000).collect::<Vec<_>>() {
        hear(&mut listener, packet);
      }
    }
    over.store(true, Ordering::Relaxed);
    let mut left = threads;
    let mut sent = 0;
    while !left.is_empty() {
      for packet in says.try_iter() {
        hear(&mut listener, packet);
      }
      let (ended, going): (Vec<_>, _) = left.into_iter().partition(|t| t.is_finished());
      sent += ended.into_iter().map(|t| t.join().unwrap()).sum::<usize>();
      left = going;
    }
    for packet in says.try_iter() {
      hear(&mut listener, packet);
    }
    assert_eq!(seen.len(), sent);
    println!("{sent} packets from four threads over {keys} key changes");
  });
}

/// The same bytes damaged in the same way for the same state.
fn damage(original: &[u8], state: &mut u64) -> Vec<u8> {
    let mut below = |sides: usize| {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state >> 11) as usize % sides.max(1)
    };
    let mut bytes = original.to_vec();
    match below(6) {
        0 | 1 => {
            for _ in 0..=below(4) {
                let at = below(bytes.len());
                bytes[at] ^= 1 << below(8);
            }
        }
        2 => bytes.truncate(below(bytes.len())),
        // Mostly the numbers at the end, which say how the frame is laid out.
        3 => {
            let last = bytes.len().min(12);
            let from = bytes.len() - last;
            bytes[from + below(last)] = [0, 0x7f, 0x80, 0xff][below(4)];
        }
        4 => {
            let (from, to) = (below(bytes.len()), below(bytes.len()));
            let len = below(bytes.len() - from.max(to));
            bytes.copy_within(from..from + len, to);
        }
        _ => (0..below(64)).for_each(|_| bytes.push(below(256) as u8)),
    }
    bytes
}

/// Whatever a gateway or a listener sends: an error, never a panic, and the
/// call goes on.
#[test]
fn garbage_is_refused_and_harms_nobody() {
    let rounds: u64 = std::env::var("DAVE_GARBAGE").map_or(30, |v| v.parse().unwrap());
    let server = Server::new();
    let (mut first, mut second) = pair(&server);
    let mut state = 0x9e37_79b9_7f4a_7c15;
    let (mut taken, sender) = (0, server.external_sender());
    for round in 0..rounds {
        // Every message of a member's arrival, damaged and then as it was.
        let mut guest = session(&server, 1_000 + round);
        let epoch = first.epoch().unwrap().as_u64();
        let append = ProposalsOperationType::APPEND;
        let proposals = server.propose(&mut guest, epoch);
        for _ in 0..8 {
            let broken = damage(&proposals, &mut state);
            if broken != proposals {
                assert!(second.process_proposals(append, &broken, None).is_err());
            }
            let revoked = damage(&proposals, &mut state);
            let _ = second.process_proposals(ProposalsOperationType::REVOKE, &revoked, None);
        }
        let output = first
            .process_proposals(append, &proposals, None)
            .unwrap()
            .expect("a commit");
        second.process_proposals(append, &proposals, None).unwrap();
        let welcome = output.welcome.expect("a welcome");
        for _ in 0..8 {
            let broken = damage(&output.commit, &mut state);
            taken += u32::from(broken != output.commit && second.process_commit(&broken).is_ok());
            let broken = damage(&welcome, &mut state);
            taken += u32::from(broken != welcome && guest.process_welcome(&broken).is_ok());
            let _ = guest.set_external_sender(&damage(&sender, &mut state));
        }
        first.process_commit(&output.commit).unwrap();
        second.process_commit(&output.commit).unwrap();
        let now = first.epoch().unwrap().as_u64();
        first.send_in_epoch(now);
        second.send_in_epoch(now);

        for _ in 0..20 {
            let packet = first.encrypt_opus(FRAME).unwrap().into_owned();
            let broken = damage(&packet, &mut state);
            let heard = second.decrypt(1, MediaType::AUDIO, &broken);
            assert!(broken == packet || heard.is_err(), "a forged packet was heard");
            let _ = second.decrypt(1, MediaType::VIDEO, &damage(&packet, &mut state));
        }
        crosses(&mut first, &mut second);
        crosses(&mut second, &mut first);
        assert_eq!(first.voice_privacy_code(), second.voice_privacy_code());
    }
    assert_eq!(taken, 0, "damaged commits or welcomes that were believed");
}
