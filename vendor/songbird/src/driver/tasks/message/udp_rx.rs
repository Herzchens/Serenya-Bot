#![allow(missing_docs)]

use super::Interconnect;
use crate::driver::DecodeConfig;
use parking_lot::Mutex;
use serenity_voice_model::id::UserId;
use std::collections::{HashMap, HashSet};

pub enum UdpRxMessage {
    SetConfig(DecodeConfig),
    ReplaceInterconnect(Interconnect),
}

#[derive(Debug, Default)]
pub struct SsrcTracker {
    pub disconnected_users: Mutex<HashSet<UserId>>,
    pub user_ssrc_map: Mutex<HashMap<UserId, u32>>,
    pub ssrc_user_map: Mutex<HashMap<u32, UserId>>,
}
