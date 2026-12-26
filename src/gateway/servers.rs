//! What the gateway reads of each server. Serenity keeps a whole copy of every
//! server per account, most of which is never looked at: topics, icons, role
//! names, members.
//!
//! Each account has a view of its own, changed only by its own connection:
//! connections deliver the same events at different times, and one that lags
//! must not bring back, for the others, a right or a listener that is gone.
//! Views that say the same share their memory, which is nearly always.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use serenity::all::{
    ChannelType, Event, Guild, GuildChannel, PermissionOverwrite, PermissionOverwriteType,
    Permissions, Role, VoiceState,
};

/// A member's or role's exception in one channel.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Overwrite {
    id: u64,
    allow: Permissions,
    deny: Permissions,
    member: bool,
}

impl Overwrite {
    fn new(from: &PermissionOverwrite) -> Option<Self> {
        let (id, member) = match from.kind {
            PermissionOverwriteType::Member(id) => (id.get(), true),
            PermissionOverwriteType::Role(id) => (id.get(), false),
            _ => return None,
        };
        Some(Self {
            id,
            allow: from.allow,
            deny: from.deny,
            member,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Channel {
    id: u64,
    /// Of voice and stage channels only.
    voice_name: Option<Box<str>>,
    /// Shared by the channels that have the same, as those of a category do.
    overwrites: Arc<[Overwrite]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct InVoice {
    user: u64,
    channel: u64,
    bot: bool,
}

/// One account's view of a server. Each list is ordered by its first ID, so
/// that the same content compares equal.
#[derive(Default)]
pub(super) struct Server {
    owner: u64,
    roles: Arc<Vec<(u64, Permissions)>>,
    channels: Arc<Vec<Channel>>,
    /// Open threads and the channel each belongs to.
    threads: Arc<Vec<(u64, u64)>>,
    voice: Arc<Vec<InVoice>>,
}

/// Puts `value` where `id` belongs in a list ordered by ID, over an older one.
fn put<T: Clone + PartialEq>(list: &mut Arc<Vec<T>>, id: u64, value: T, id_of: impl Fn(&T) -> u64) {
    match list.binary_search_by_key(&id, id_of) {
        // Left alone, so that shared memory stays shared.
        Ok(at) if list[at] == value => {}
        Ok(at) => Arc::make_mut(list)[at] = value,
        Err(at) => Arc::make_mut(list).insert(at, value),
    }
}

fn drop_where<T: Clone>(list: &mut Arc<Vec<T>>, gone: impl Fn(&T) -> bool) {
    if list.iter().any(&gone) {
        Arc::make_mut(list).retain(|item| !gone(item));
    }
}

/// Takes over the memory of an equal list, if there is one.
fn share<'a, T: PartialEq + 'a>(
    own: &mut Arc<Vec<T>>,
    mut others: impl Iterator<Item = &'a Arc<Vec<T>>>,
) {
    if let Some(same) = others.find(|other| Arc::ptr_eq(own, other) || **own == ***other) {
        *own = same.clone();
    }
}

impl Server {
    /// The voice channel `user` is in.
    pub fn voice_of(&self, user: u64) -> Option<u64> {
        let state = self.voice.iter().find(|v| v.user == user)?;
        Some(state.channel)
    }

    /// The people in a voice channel. Someone not known to be a bot is one.
    pub fn people_in(&self, channel: u64) -> impl Iterator<Item = u64> {
        self.voice
            .iter()
            .filter(move |v| v.channel == channel && !v.bot)
            .map(|v| v.user)
    }

    /// Voice and stage channels with their names.
    pub fn voice_channels(&self) -> impl Iterator<Item = (u64, &str)> {
        self.channels
            .iter()
            .filter_map(|c| Some((c.id, c.voice_name.as_deref()?)))
    }

    /// Whether `user` sees a voice channel and may enter it.
    pub fn admits(&self, guild: u64, channel: u64, user: u64, roles: impl Fn(u64) -> bool) -> bool {
        let needed = Permissions::VIEW_CHANNEL | Permissions::CONNECT;
        self.voice_channels().any(|(id, _)| id == channel)
            && self
                .permissions_in(guild, channel, user, roles)
                .is_some_and(|held| held.contains(needed))
    }

    /// What `user` may do in a channel or thread; `None` if it is not known.
    pub fn permissions_in(
        &self,
        guild: u64,
        channel: u64,
        user: u64,
        roles: impl Fn(u64) -> bool,
    ) -> Option<Permissions> {
        let find = |id: u64| self.channels.iter().find(|c| c.id == id);
        let channel = find(channel).or_else(|| {
            let (_, parent) = self.threads.iter().find(|(id, _)| *id == channel)?;
            find(*parent)
        })?;
        if user == self.owner {
            return Some(Permissions::all());
        }
        // The role of everyone has the ID of the server.
        let mut held = self
            .roles
            .iter()
            .filter(|(id, _)| *id == guild || roles(*id))
            .fold(Permissions::empty(), |all, (_, role)| all | *role);
        if held.contains(Permissions::ADMINISTRATOR) {
            return Some(Permissions::all());
        }
        // Each level takes away before it gives, and the next one overrules it.
        let everyone = |o: &Overwrite| !o.member && o.id == guild;
        let role = |o: &Overwrite| !o.member && o.id != guild && roles(o.id);
        let member = |o: &Overwrite| o.member && o.id == user;
        let levels: [&dyn Fn(&Overwrite) -> bool; 3] = [&everyone, &role, &member];
        for level in levels {
            let (mut allow, mut deny) = (Permissions::empty(), Permissions::empty());
            for overwrite in channel.overwrites.iter().filter(|o| level(o)) {
                allow |= overwrite.allow;
                deny |= overwrite.deny;
            }
            held = (held & !deny) | allow;
        }
        Some(held)
    }

    fn set_roles<'a>(&mut self, roles: impl Iterator<Item = &'a Role>) {
        let mut kept: Vec<_> = roles.map(|r| (r.id.get(), r.permissions)).collect();
        kept.sort_unstable_by_key(|(id, _)| *id);
        self.roles = Arc::new(kept);
    }

    fn set_role(&mut self, role: &Role) {
        let id = role.id.get();
        put(&mut self.roles, id, (id, role.permissions), |(id, _)| *id);
    }

    fn set_channel(&mut self, channel: &GuildChannel) {
        let overwrites: Vec<Overwrite> = channel
            .permission_overwrites
            .iter()
            .filter_map(Overwrite::new)
            .collect();
        let same = self.channels.iter().find(|c| *c.overwrites == *overwrites);
        let overwrites = same.map_or_else(|| overwrites.into(), |c| c.overwrites.clone());
        let id = channel.id.get();
        let voice = matches!(channel.kind, ChannelType::Voice | ChannelType::Stage);
        let kept = Channel {
            id,
            voice_name: voice.then(|| channel.name.as_str().into()),
            overwrites,
        };
        put(&mut self.channels, id, kept, |c| c.id);
    }

    /// Archived threads are dropped: one is opened again before anybody can
    /// write in it, and nothing says when it is gone for good.
    fn set_thread(&mut self, thread: &GuildChannel) {
        let id = thread.id.get();
        let archived = thread.thread_metadata.is_some_and(|m| m.archived);
        match thread.parent_id {
            Some(parent) if !archived => {
                put(&mut self.threads, id, (id, parent.get()), |(id, _)| *id);
            }
            _ => drop_where(&mut self.threads, |(known, _)| *known == id),
        }
    }

    fn is_bot(&self, user: u64) -> bool {
        self.voice.iter().any(|v| v.user == user && v.bot)
    }

    /// `known_bot` tells what else is known of a user: not every account is
    /// told who everybody is, and nobody turns from a bot into a person.
    fn set_voice(&mut self, state: &VoiceState, known_bot: impl Fn(u64) -> bool) {
        let user = state.user_id.get();
        let Some(channel) = state.channel_id else {
            return drop_where(&mut self.voice, |v| v.user == user);
        };
        let told = state.member.as_ref().map(|m| m.user.bot);
        let kept = InVoice {
            user,
            channel: channel.get(),
            bot: told.unwrap_or_else(|| self.is_bot(user) || known_bot(user)),
        };
        put(&mut self.voice, user, kept, |v| v.user);
    }

    /// Everything anew, as after a lost connection.
    fn replace(&mut self, guild: &Guild, known_bot: impl Fn(u64) -> bool) {
        self.owner = guild.owner_id.get();
        self.set_roles(guild.roles.values());
        self.channels = Arc::new(Vec::with_capacity(guild.channels.len()));
        for channel in guild.channels.values() {
            self.set_channel(channel);
        }
        self.threads = Arc::default();
        for thread in &guild.threads {
            self.set_thread(thread);
        }
        let mut voice: Vec<InVoice> = guild
            .voice_states
            .values()
            .filter_map(|state| {
                let user = state.user_id.get();
                let member = state.member.as_ref();
                let member = member.or_else(|| guild.members.get(&state.user_id));
                let known = || self.is_bot(user) || known_bot(user);
                Some(InVoice {
                    user,
                    channel: state.channel_id?.get(),
                    bot: member.map_or_else(known, |m| m.user.bot),
                })
            })
            .collect();
        voice.sort_unstable_by_key(|v| v.user);
        self.voice = Arc::new(voice);
    }

    /// Gives up its own copy of whatever another view holds as well.
    fn share_with(&mut self, others: &[(usize, Self)]) {
        share(&mut self.roles, others.iter().map(|(_, o)| &o.roles));
        share(&mut self.channels, others.iter().map(|(_, o)| &o.channels));
        share(&mut self.threads, others.iter().map(|(_, o)| &o.threads));
        share(&mut self.voice, others.iter().map(|(_, o)| &o.voice));
    }
}

/// How far one account's connection has come.
#[derive(Default)]
struct Account {
    user: u64,
    /// Servers announced and not received yet.
    awaited: HashSet<u64>,
    /// The last of them has just come in.
    complete: bool,
}

#[derive(Default)]
struct State {
    /// The views of the accounts that are members.
    servers: HashMap<u64, Vec<(usize, Server)>>,
    accounts: Vec<Account>,
}

impl State {
    fn view(&self, account: usize, guild: u64) -> Option<&Server> {
        let views = self.servers.get(&guild)?;
        views
            .iter()
            .find_map(|(owner, view)| (*owner == account).then_some(view))
    }

    /// The account is not, or not visibly, in the server any more.
    fn leave(&mut self, account: usize, guild: u64) {
        if let Some(views) = self.servers.get_mut(&guild) {
            views.retain(|(owner, _)| *owner != account);
            if views.is_empty() {
                self.servers.remove(&guild);
            }
        }
    }

    /// Changes the account's view, which also gets to ask what the others
    /// know to be a bot.
    fn change(
        &mut self,
        account: usize,
        guild: u64,
        change: impl FnOnce(&mut Server, &dyn Fn(u64) -> bool),
    ) {
        let Some(views) = self.servers.get_mut(&guild) else {
            return;
        };
        let Some(at) = views.iter().position(|(owner, _)| *owner == account) else {
            return;
        };
        let (_, mut view) = views.swap_remove(at);
        change(&mut view, &|user| views.iter().any(|(_, o)| o.is_bot(user)));
        view.share_with(views);
        views.push((account, view));
    }

    fn apply(&mut self, account: usize, event: &Event) {
        match event {
            Event::Ready(event) => {
                let ready = &event.ready;
                let (shard, shards) = ready
                    .shard
                    .map_or((0, 1), |s| (u64::from(s.id.0), u64::from(s.total.max(1))));
                let here = |guild: &u64| (guild >> 22) % shards == shard;
                // A new connection: whatever the last one knew is out of date.
                // Other shards of the account have servers of their own.
                let known: Vec<u64> = self.servers.keys().copied().filter(here).collect();
                for guild in known {
                    self.leave(account, guild);
                }
                let connection = &mut self.accounts[account];
                connection.user = ready.user.id.get();
                connection.complete = false;
                connection.awaited.retain(|guild| !here(guild));
                let announced = ready.guilds.iter().map(|g| g.id.get());
                connection.awaited.extend(announced);
            }
            Event::GuildCreate(event) => {
                let guild = event.guild.id.get();
                let views = self.servers.entry(guild).or_default();
                if !views.iter().any(|(owner, _)| *owner == account) {
                    views.reserve_exact(1);
                    views.push((account, Server::default()));
                }
                self.change(account, guild, |server, known_bot| {
                    server.replace(&event.guild, known_bot);
                });
                let connection = &mut self.accounts[account];
                connection.awaited.remove(&guild);
                if connection.awaited.is_empty() {
                    connection.awaited = HashSet::new();
                    connection.complete = true;
                }
            }
            Event::GuildDelete(event) => {
                let guild = event.guild.id.get();
                self.leave(account, guild);
                let awaited = &mut self.accounts[account].awaited;
                if event.guild.unavailable {
                    awaited.insert(guild);
                } else {
                    awaited.remove(&guild);
                }
            }
            Event::GuildUpdate(event) => {
                self.change(account, event.guild.id.get(), |server, _| {
                    server.owner = event.guild.owner_id.get();
                    server.set_roles(event.guild.roles.values());
                });
            }
            Event::GuildRoleCreate(event) => self.role(account, &event.role),
            Event::GuildRoleUpdate(event) => self.role(account, &event.role),
            Event::GuildRoleDelete(event) => {
                let gone = event.role_id.get();
                self.change(account, event.guild_id.get(), |server, _| {
                    drop_where(&mut server.roles, |(id, _)| *id == gone);
                });
            }
            Event::ChannelCreate(event) => self.channel(account, &event.channel),
            Event::ChannelUpdate(event) => self.channel(account, &event.channel),
            Event::ChannelDelete(event) => {
                let gone = event.channel.id.get();
                self.change(account, event.channel.guild_id.get(), |server, _| {
                    drop_where(&mut server.channels, |c| c.id == gone);
                    drop_where(&mut server.threads, |(_, parent)| *parent == gone);
                });
            }
            Event::ThreadCreate(event) => self.thread(account, &event.thread),
            Event::ThreadUpdate(event) => self.thread(account, &event.thread),
            Event::ThreadDelete(event) => {
                let gone = event.thread.id.get();
                self.change(account, event.thread.guild_id.get(), |server, _| {
                    drop_where(&mut server.threads, |(id, _)| *id == gone);
                });
            }
            Event::ThreadListSync(event) => {
                self.change(account, event.guild_id.get(), |server, _| {
                    // All there are in these channels, or in the server.
                    let synced = |parent: u64| {
                        let of = event.channel_ids.as_ref();
                        of.is_none_or(|all| all.iter().any(|c| c.get() == parent))
                    };
                    drop_where(&mut server.threads, |(_, parent)| synced(*parent));
                    event.threads.iter().for_each(|t| server.set_thread(t));
                });
            }
            Event::VoiceStateUpdate(event) => {
                let state = &event.voice_state;
                if let Some(guild) = state.guild_id {
                    self.change(account, guild.get(), |server, known_bot| {
                        server.set_voice(state, known_bot);
                    });
                }
            }
            _ => {}
        }
    }

    fn role(&mut self, account: usize, role: &Role) {
        self.change(account, role.guild_id.get(), |server, _| {
            server.set_role(role);
        });
    }

    fn channel(&mut self, account: usize, channel: &GuildChannel) {
        self.change(account, channel.guild_id.get(), |server, _| {
            server.set_channel(channel);
        });
    }

    fn thread(&mut self, account: usize, thread: &GuildChannel) {
        self.change(account, thread.guild_id.get(), |server, _| {
            server.set_thread(thread);
        });
    }
}

pub(super) struct Servers(RwLock<State>);

impl Servers {
    pub fn new(accounts: usize) -> Self {
        Self(RwLock::new(State {
            servers: HashMap::new(),
            accounts: (0..accounts).map(|_| Account::default()).collect(),
        }))
    }

    fn read(&self) -> RwLockReadGuard<'_, State> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes in what `account` was told. Must be called in the order of arrival.
    pub fn apply(&self, account: usize, event: &Event) {
        // By far the most frequent, and it changes nothing here.
        if matches!(event, Event::MessageCreate(_)) {
            return;
        }
        let mut state = self.0.write().unwrap_or_else(PoisonError::into_inner);
        state.apply(account, event);
    }

    /// Reads a server as `account` knows it; `None` if it is not a member.
    pub fn read_server<T>(
        &self,
        account: usize,
        guild: u64,
        read: impl FnOnce(&Server) -> T,
    ) -> Option<T> {
        self.read().view(account, guild).map(read)
    }

    /// Whether `account` is a member, and the voice channel it is in.
    pub fn standing(&self, account: usize, guild: u64) -> Option<Option<u64>> {
        let state = self.read();
        let server = state.view(account, guild)?;
        Some(server.voice_of(state.accounts[account].user))
    }

    /// Memberships of all accounts, and how many of them are in a voice channel.
    pub fn reach(&self) -> (usize, usize) {
        let state = self.read();
        let views = state.servers.values().flatten();
        views.fold((0, 0), |(servers, calls), (account, server)| {
            let user = state.accounts[*account].user;
            let calling = server.voice_of(user).is_some();
            (servers + 1, calls + usize::from(calling))
        })
    }

    /// The user ID of an account, 0 before it has connected.
    pub fn user(&self, account: usize) -> u64 {
        self.read().accounts[account].user
    }

    /// How many people are in voice channels with any of the accounts, each
    /// counted once.
    pub fn audience(&self) -> usize {
        let state = self.read();
        let mut people = HashSet::new();
        for (account, server) in state.servers.values().flatten() {
            if let Some(channel) = server.voice_of(state.accounts[*account].user) {
                people.extend(server.people_in(channel));
            }
        }
        // Not everyone is told that they are bots.
        for account in &state.accounts {
            people.remove(&account.user);
        }
        people.len()
    }

    /// True once after the last awaited server of `account` has come in.
    pub fn take_complete(&self, account: usize) -> bool {
        let mut state = self.0.write().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut state.accounts[account].complete)
    }
}

#[cfg(test)]
pub(super) mod tests;
