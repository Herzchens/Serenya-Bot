//! The storage a session gives to MLS: the keys MLS reads back, and nothing else.
//!
//! OpenMLS also writes the whole state of a group (its tree, context, secrets
//! and proposals) after every change, for an application that loads the group
//! again later. A DAVE session never does: its group lives and dies with it. So
//! those writes are not kept, reading them finds nothing, and there is no second
//! copy of a group's secrets in memory. What is kept is wiped when it goes.

use std::sync::{PoisonError, RwLock};

use openmls_traits::storage::{CURRENT_VERSION, StorageProvider, traits};
use serde::{Serialize, de::DeserializeOwned};
use zeroize::Zeroizing;

const LEAF_KEY: u8 = 0;
const EPOCH_KEYS: u8 = 1;
const KEY_PACKAGE: u8 = 2;
const PSK: u8 = 3;

struct Entry {
  kind: u8,
  key: Box<[u8]>,
  value: Zeroizing<Box<[u8]>>,
}

/// A session holds a handful of entries, so they are looked for one by one.
#[derive(Default)]
pub struct KeyStore {
  entries: RwLock<Vec<Entry>>,
}

impl KeyStore {
  /// Forgets every key.
  pub fn clear(&self) {
    *self.entries.write().unwrap_or_else(PoisonError::into_inner) = Vec::new();
  }

  fn put(
    &self,
    kind: u8,
    key: &impl Serialize,
    value: &(impl Serialize + ?Sized),
  ) -> Result<(), serde_json::Error> {
    let entry = Entry {
      kind,
      key: serde_json::to_vec(key)?.into(),
      value: Zeroizing::new(Zeroizing::new(serde_json::to_vec(value)?).as_slice().into()),
    };
    let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
    entries.retain(|old| old.kind != kind || old.key != entry.key);
    entries.push(entry);
    Ok(())
  }

  fn get<V: DeserializeOwned>(
    &self,
    kind: u8,
    key: &impl Serialize,
  ) -> Result<Option<V>, serde_json::Error> {
    let key = serde_json::to_vec(key)?;
    let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
    entries
      .iter()
      .find(|entry| entry.kind == kind && *entry.key == *key)
      .map(|entry| serde_json::from_slice(&entry.value))
      .transpose()
  }

  fn delete(&self, kind: u8, key: &impl Serialize) -> Result<(), serde_json::Error> {
    let key = serde_json::to_vec(key)?;
    let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
    entries.retain(|old| old.kind != kind || *old.key != *key);
    Ok(())
  }

  /// Deletes the entries whose keys are tuples that begin with `first`.
  fn delete_all(&self, kind: u8, first: &impl Serialize) -> Result<(), serde_json::Error> {
    // The comma ends the first member, so no longer one is taken for it.
    let mut start = serde_json::to_vec(&(first,))?;
    start.pop();
    start.push(b',');
    let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
    entries.retain(|old| old.kind != kind || !old.key.starts_with(&start));
    Ok(())
  }
}

impl StorageProvider<CURRENT_VERSION> for KeyStore {
  type Error = serde_json::Error;

  fn write_mls_join_config<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _config: &MlsGroupJoinConfig,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn append_own_leaf_node<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    LeafNode: traits::LeafNode<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _leaf_node: &LeafNode,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn queue_proposal<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _proposal_ref: &ProposalRef,
    _proposal: &QueuedProposal,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_tree<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    TreeSync: traits::TreeSync<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _tree: &TreeSync,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_interim_transcript_hash<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _interim_transcript_hash: &InterimTranscriptHash,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_context<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    GroupContext: traits::GroupContext<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _group_context: &GroupContext,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_confirmation_tag<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _confirmation_tag: &ConfirmationTag,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_group_state<
    GroupState: traits::GroupState<CURRENT_VERSION>,
    GroupId: traits::GroupId<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _group_state: &GroupState,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_message_secrets<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _message_secrets: &MessageSecrets,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_resumption_psk_store<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _resumption_psk_store: &ResumptionPskStore,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_own_leaf_index<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _own_leaf_index: &LeafNodeIndex,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_group_epoch_secrets<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _group_epoch_secrets: &GroupEpochSecrets,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_signature_key_pair<
    SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
    SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
  >(
    &self,
    _public_key: &SignaturePublicKey,
    _signature_key_pair: &SignatureKeyPair,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn write_encryption_key_pair<
    EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
    HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
  >(
    &self,
    public_key: &EncryptionKey,
    key_pair: &HpkeKeyPair,
  ) -> Result<(), Self::Error> {
    self.put(LEAF_KEY, public_key, key_pair)
  }

  fn write_encryption_epoch_key_pairs<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    EpochKey: traits::EpochKey<CURRENT_VERSION>,
    HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
  >(
    &self,
    group_id: &GroupId,
    epoch: &EpochKey,
    leaf_index: u32,
    key_pairs: &[HpkeKeyPair],
  ) -> Result<(), Self::Error> {
    self.put(EPOCH_KEYS, &(group_id, epoch, leaf_index), key_pairs)
  }

  fn write_key_package<
    HashReference: traits::HashReference<CURRENT_VERSION>,
    KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
  >(
    &self,
    hash_ref: &HashReference,
    key_package: &KeyPackage,
  ) -> Result<(), Self::Error> {
    self.put(KEY_PACKAGE, hash_ref, key_package)
  }

  fn write_psk<
    PskId: traits::PskId<CURRENT_VERSION>,
    PskBundle: traits::PskBundle<CURRENT_VERSION>,
  >(
    &self,
    psk_id: &PskId,
    psk: &PskBundle,
  ) -> Result<(), Self::Error> {
    self.put(PSK, psk_id, psk)
  }

  fn mls_group_join_config<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<MlsGroupJoinConfig>, Self::Error> {
    Ok(None)
  }

  fn own_leaf_nodes<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    LeafNode: traits::LeafNode<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Vec<LeafNode>, Self::Error> {
    Ok(Vec::new())
  }

  fn queued_proposal_refs<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Vec<ProposalRef>, Self::Error> {
    Ok(Vec::new())
  }

  fn queued_proposals<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Vec<(ProposalRef, QueuedProposal)>, Self::Error> {
    Ok(Vec::new())
  }

  fn tree<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    TreeSync: traits::TreeSync<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<TreeSync>, Self::Error> {
    Ok(None)
  }

  fn group_context<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    GroupContext: traits::GroupContext<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<GroupContext>, Self::Error> {
    Ok(None)
  }

  fn interim_transcript_hash<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<InterimTranscriptHash>, Self::Error> {
    Ok(None)
  }

  fn confirmation_tag<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<ConfirmationTag>, Self::Error> {
    Ok(None)
  }

  fn group_state<
    GroupState: traits::GroupState<CURRENT_VERSION>,
    GroupId: traits::GroupId<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<GroupState>, Self::Error> {
    Ok(None)
  }

  fn message_secrets<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<MessageSecrets>, Self::Error> {
    Ok(None)
  }

  fn resumption_psk_store<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<ResumptionPskStore>, Self::Error> {
    Ok(None)
  }

  fn own_leaf_index<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<LeafNodeIndex>, Self::Error> {
    Ok(None)
  }

  fn group_epoch_secrets<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<Option<GroupEpochSecrets>, Self::Error> {
    Ok(None)
  }

  fn signature_key_pair<
    SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
    SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
  >(
    &self,
    _public_key: &SignaturePublicKey,
  ) -> Result<Option<SignatureKeyPair>, Self::Error> {
    Ok(None)
  }

  fn encryption_key_pair<
    HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
  >(
    &self,
    public_key: &EncryptionKey,
  ) -> Result<Option<HpkeKeyPair>, Self::Error> {
    self.get(LEAF_KEY, public_key)
  }

  fn encryption_epoch_key_pairs<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    EpochKey: traits::EpochKey<CURRENT_VERSION>,
    HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
  >(
    &self,
    group_id: &GroupId,
    epoch: &EpochKey,
    leaf_index: u32,
  ) -> Result<Vec<HpkeKeyPair>, Self::Error> {
    Ok(
      self
        .get(EPOCH_KEYS, &(group_id, epoch, leaf_index))?
        .unwrap_or_default(),
    )
  }

  fn key_package<
    KeyPackageRef: traits::HashReference<CURRENT_VERSION>,
    KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
  >(
    &self,
    hash_ref: &KeyPackageRef,
  ) -> Result<Option<KeyPackage>, Self::Error> {
    self.get(KEY_PACKAGE, hash_ref)
  }

  fn psk<PskBundle: traits::PskBundle<CURRENT_VERSION>, PskId: traits::PskId<CURRENT_VERSION>>(
    &self,
    psk_id: &PskId,
  ) -> Result<Option<PskBundle>, Self::Error> {
    self.get(PSK, psk_id)
  }

  fn remove_proposal<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
    _proposal_ref: &ProposalRef,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_own_leaf_nodes<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_group_config<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_tree<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_confirmation_tag<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_group_state<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_context<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_interim_transcript_hash<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_message_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_all_resumption_psk_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_own_leaf_index<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_group_epoch_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn clear_proposal_queue<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
  >(
    &self,
    _group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_signature_key_pair<SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>>(
    &self,
    _public_key: &SignaturePublicKey,
  ) -> Result<(), Self::Error> {
    Ok(())
  }

  fn delete_encryption_key_pair<EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>>(
    &self,
    public_key: &EncryptionKey,
  ) -> Result<(), Self::Error> {
    self.delete(LEAF_KEY, public_key)
  }

  fn delete_encryption_epoch_key_pairs<
    GroupId: traits::GroupId<CURRENT_VERSION>,
    EpochKey: traits::EpochKey<CURRENT_VERSION>,
  >(
    &self,
    group_id: &GroupId,
    epoch: &EpochKey,
    leaf_index: u32,
  ) -> Result<(), Self::Error> {
    self.delete(EPOCH_KEYS, &(group_id, epoch, leaf_index))
  }

  fn delete_all_encryption_epoch_key_pairs<GroupId: traits::GroupId<CURRENT_VERSION>>(
    &self,
    group_id: &GroupId,
  ) -> Result<(), Self::Error> {
    self.delete_all(EPOCH_KEYS, group_id)
  }

  fn delete_key_package<KeyPackageRef: traits::HashReference<CURRENT_VERSION>>(
    &self,
    hash_ref: &KeyPackageRef,
  ) -> Result<(), Self::Error> {
    self.delete(KEY_PACKAGE, hash_ref)
  }

  fn delete_psk<PskKey: traits::PskId<CURRENT_VERSION>>(
    &self,
    psk_id: &PskKey,
  ) -> Result<(), Self::Error> {
    self.delete(PSK, psk_id)
  }
}

#[cfg(test)]
mod tests {
  use openmls::group::GroupId;

  use super::*;

  #[test]
  fn an_entry_is_replaced_found_and_deleted_by_kind_and_key() {
    let store = KeyStore::default();
    store.put(PSK, &1, &"one").unwrap();
    store.put(PSK, &1, &"two").unwrap();
    store.put(KEY_PACKAGE, &1, &"three").unwrap();
    assert_eq!(store.get::<String>(PSK, &1).unwrap().unwrap(), "two");
    assert_eq!(store.get::<String>(PSK, &2).unwrap(), None);
    store.delete(PSK, &1).unwrap();
    assert_eq!(store.get::<String>(PSK, &1).unwrap(), None);
    assert_eq!(
      store.get::<String>(KEY_PACKAGE, &1).unwrap().unwrap(),
      "three"
    );
    store.clear();
    assert!(store.entries.read().unwrap().is_empty());
  }

  /// A group that is joined again must not leave its old keys behind, nor take
  /// those of another one with it.
  #[test]
  fn the_keys_of_all_epochs_of_one_group_are_deleted() {
    let store = KeyStore::default();
    let (group, longer) = (GroupId::from_slice(&[1]), GroupId::from_slice(&[1, 2]));
    for epoch in 0..3 {
      store.put(EPOCH_KEYS, &(&group, epoch, 0), &epoch).unwrap();
    }
    store.put(EPOCH_KEYS, &(&longer, 0, 0), &7).unwrap();
    store.put(PSK, &(&group, 0, 0), &8).unwrap();
    store.delete_all_encryption_epoch_key_pairs(&group).unwrap();
    assert_eq!(store.entries.read().unwrap().len(), 2);
    let kept = store.get::<u8>(EPOCH_KEYS, &(&longer, 0, 0)).unwrap();
    assert_eq!(kept, Some(7));
  }
}
