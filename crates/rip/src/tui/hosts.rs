//! One TUI over many ripd. The machine the TUI was started against (this one, or `--host` /
//! `--remote`) is the default; each saved host is a peer. Everything the TUI keeps per thread is
//! keyed by the thread's *key*: the bare id for the default machine (so a single-host setup looks
//! exactly as before), `host/id` for a peer (host names never contain `/`, ids never do either).
//! The key is made when a message comes in from a peer's stream (`scope_msg`) and taken apart
//! when an RPC goes out (`App::unscope`), so every call is routed to the machine of its thread
//! through the one place that calls ripd (`App::call`).

use super::{App, Msg};
use crate::conn::{Conn, Target};
use anyhow::{Context, Result, bail};
use rip_proto::{Role, SearchHit, Thread};
use serde_json::Value;
use std::sync::Arc;

/// Opens a connection to one ripd without starting it (a restart is somebody else's call).
pub(super) type Dial = Arc<dyn Fn() -> Result<Conn> + Send + Sync>;

/// A saved host the TUI follows next to the default one. It starts offline: the first thread list
/// its stream delivers makes it `up`, a lost connection makes it offline again, and the stream
/// goes on reconnecting by itself.
pub(super) struct Peer {
    pub name: String,
    pub dial: Dial,
    /// For calls; dialled on the first one and again after one failed.
    pub conn: Option<Conn>,
    pub up: bool,
}

impl Peer {
    pub fn new(name: &str, dial: Dial) -> Self {
        Self {
            name: name.into(),
            dial,
            conn: None,
            up: false,
        }
    }

    pub fn of(t: &Target) -> Self {
        let t = t.clone();
        Self::new(&t.label(), Arc::new(move || Conn::attach_to(&t)))
    }
}

/// The key of thread `id` on `host` (`""`: the default machine).
pub(super) fn key(host: &str, id: &str) -> String {
    if host.is_empty() {
        id.into()
    } else {
        format!("{host}/{id}")
    }
}

/// The peer a key belongs to (`None`: the default machine).
pub(super) fn owner(peers: &[Peer], key: &str) -> Option<usize> {
    let (host, _) = key.split_once('/')?;
    peers.iter().position(|p| p.name == host)
}

/// The id as the thread's own ripd knows it (and is shown), without the host.
pub(super) fn bare(key: &str) -> &str {
    key.split_once('/').map_or(key, |(_, id)| id)
}

/// First 8 characters of an id, for places where the thread has no title yet.
pub(super) fn short(key: &str) -> String {
    bare(key).chars().take(8).collect()
}

/// Every thread id a peer's ripd mentions becomes a key.
fn scope_thread(host: &str, t: &mut Thread) {
    t.id = key(host, &t.id);
    t.created_by = t.created_by.take().map(|p| key(host, &p));
    if let Role::Worker { parent, .. } = &mut t.role {
        *parent = key(host, parent);
    }
}

pub(super) fn scope_msg(host: &str, m: Msg) -> Msg {
    if host.is_empty() {
        return m;
    }
    let k = |id: String| key(host, &id);
    match m {
        Msg::Snapshot(mut l) => {
            l.iter_mut().for_each(|t| scope_thread(host, t));
            Msg::Snapshot(l)
        }
        Msg::Thread(mut t) => {
            scope_thread(host, &mut t);
            Msg::Thread(t)
        }
        Msg::Removed(id) => Msg::Removed(k(id)),
        Msg::Event(e, mut ev) => {
            ev.thread = k(ev.thread);
            Msg::Event(e, ev)
        }
        Msg::Delta(e, t, kind, text) => Msg::Delta(e, k(t), kind, text),
        Msg::Activity(t, a) => Msg::Activity(k(t), a),
        Msg::Usage(t, u) => Msg::Usage(k(t), u),
        Msg::Queue(e, t, q) => Msg::Queue(e, k(t), q),
        Msg::Commands(e, t, c) => Msg::Commands(e, k(t), c),
        Msg::Resume(e, t, r, a) => Msg::Resume(e, k(t), r, a),
        m @ (Msg::Daemon(_)
        | Msg::Down
        | Msg::Limits(_)
        | Msg::Host(..)
        | Msg::Tail(..)
        | Msg::Drawer(_)
        | Msg::Note(_)
        | Msg::Panel(_)
        | Msg::History(..)) => m,
    }
}

impl App {
    /// A session on this machine follows every saved host too; `--host` / `--remote` narrow it to
    /// that one machine.
    pub(super) fn follow_hosts(&mut self) {
        if crate::conn::current().is_remote() {
            return;
        }
        match crate::conn::all_targets() {
            Ok(t) => self.add_peers(&t[1..]),
            Err(e) => self.status = format!("{e:#}"),
        }
    }

    /// Follow these hosts too (the default machine is not among them).
    pub(super) fn add_peers(&mut self, targets: &[Target]) {
        self.peers.extend(targets.iter().map(Peer::of));
    }

    pub(super) fn host_of(&self, key: &str) -> Option<usize> {
        owner(&self.peers, key)
    }

    /// The thread's machine and its id there.
    pub(super) fn unscope<'a>(&self, key: &'a str) -> (Option<usize>, &'a str) {
        match owner(&self.peers, key) {
            Some(i) => (Some(i), bare(key)),
            None => (None, key),
        }
    }

    /// The host of a thread's key as the lists show it; nothing while there is only one machine.
    pub(super) fn badge(&self, key: &str) -> Option<&str> {
        if self.peers.is_empty() {
            return None;
        }
        Some(
            self.host_of(key)
                .map_or(self.home_name.as_str(), |i| &*self.peers[i].name),
        )
    }

    /// What the terminal title and notifications call a thread: its label, and where it runs when
    /// that is not this machine.
    pub(super) fn titled(&self, t: &Thread) -> String {
        match self.host_of(&t.id) {
            Some(i) => format!("{} @{}", self.label(t), self.peers[i].name),
            None => self.label(t),
        }
    }

    /// The thread lives on a saved host the TUI cannot reach right now.
    pub(super) fn offline(&self, key: &str) -> bool {
        self.host_of(key).is_some_and(|i| !self.peers[i].up)
    }

    /// The thread's machine (or this session's, when `key` is not a thread) answers.
    pub(super) fn link_up(&self, key: Option<&str>) -> bool {
        match key.and_then(|k| self.host_of(k)) {
            Some(i) => self.peers[i].up,
            None => self.connected,
        }
    }

    /// Peers that do not answer, in order.
    pub(super) fn down_hosts(&self) -> Vec<&str> {
        self.peers
            .iter()
            .filter(|p| !p.up)
            .map(|p| p.name.as_str())
            .collect()
    }

    pub(super) fn dial_of(&self, host: Option<usize>) -> Dial {
        match host {
            Some(i) => self.peers[i].dial.clone(),
            None => Arc::new(Conn::attach),
        }
    }

    /// `thread` in `p` may be a key: it is made the id its ripd knows, and the host to ask comes
    /// back. Calls that name no thread go to the default machine.
    pub(super) fn unscope_params(&self, p: &mut Value) -> Option<usize> {
        let key = p.get("thread")?.as_str()?;
        let (host, id) = self.unscope(key);
        if host.is_some() {
            p["thread"] = Value::from(id);
        }
        host
    }

    pub(super) fn call(&mut self, method: &str, mut params: Value) -> Option<Value> {
        let host = self.unscope_params(&mut params);
        self.call_on(host, method, params)
    }

    pub(super) fn call_on(
        &mut self,
        host: Option<usize>,
        method: &str,
        params: Value,
    ) -> Option<Value> {
        match self.try_call(host, method, params) {
            Ok(v) => Some(v),
            Err(e) => {
                self.status = format!("{e:#}");
                None
            }
        }
    }

    /// The call, with ripd's own refusal (`RpcFail`) kept as the error. A lost connection is
    /// replaced for the next call (the daemon may have restarted); an offline peer is not dialled.
    pub(super) fn try_call(
        &mut self,
        host: Option<usize>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let lost = |e: &anyhow::Error| e.downcast_ref::<crate::conn::RpcFail>().is_none();
        match host {
            None => {
                let r = self.conn.call(method, params);
                if let Err(e) = &r
                    && lost(e)
                    && let Ok(c) = Conn::attach()
                {
                    self.conn = c;
                }
                r
            }
            Some(i) => {
                let p = &mut self.peers[i];
                if !p.up {
                    bail!("{} is offline", p.name);
                }
                if p.conn.is_none() {
                    p.conn = Some((p.dial)().with_context(|| format!("host '{}'", p.name))?);
                }
                let r = p
                    .conn
                    .as_mut()
                    .map_or_else(|| bail!("no connection"), |c| c.call(method, params));
                if let Err(e) = &r
                    && lost(e)
                {
                    p.conn = None;
                }
                r.with_context(|| format!("host '{}'", p.name))
            }
        }
    }

    /// A call that answers with a thread, ready for the lists.
    pub(super) fn call_thread(&mut self, method: &str, mut params: Value) -> Option<Thread> {
        let host = self.unscope_params(&mut params);
        let v = self.call_on(host, method, params)?;
        self.thread_from(host, v)
    }

    pub(super) fn thread_from(&self, host: Option<usize>, v: Value) -> Option<Thread> {
        let mut t: Thread = serde_json::from_value(v).ok()?;
        if let Some(i) = host {
            scope_thread(&self.peers[i].name, &mut t);
        }
        Some(t)
    }

    /// `search` on every machine that answers, best matches first. The default machine failing is
    /// an error (as it always was); a peer that does not answer just has no hits.
    pub(super) fn search_all(&mut self, query: &str) -> Option<Vec<SearchHit>> {
        let ask = serde_json::json!({"query": query, "limit": 30});
        let mut hits: Vec<SearchHit> = self
            .call_on(None, "search", ask.clone())
            .and_then(|v| serde_json::from_value(v).ok())?;
        for i in 0..self.peers.len() {
            let Ok(v) = self.try_call(Some(i), "search", ask.clone()) else {
                continue;
            };
            let name = self.peers[i].name.clone();
            if let Ok(mut more) = serde_json::from_value::<Vec<SearchHit>>(v) {
                more.iter_mut()
                    .for_each(|h| h.thread_id = key(&name, &h.thread_id));
                hits.extend(more);
            }
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(30);
        Some(hits)
    }

    /// A peer's message: its thread list (re)connects it, a lost connection takes it offline. Its
    /// ripd's daemon state, limits and clock say nothing about this machine's.
    pub(super) fn net_peer(&mut self, i: usize, m: Msg) {
        match m {
            Msg::Snapshot(list) => {
                let p = &mut self.peers[i];
                p.up = true;
                p.conn = None;
                self.replace_host(Some(i), list);
            }
            Msg::Down => {
                let p = &mut self.peers[i];
                (p.up, p.conn) = (false, None);
            }
            Msg::Daemon(_) | Msg::Limits(_) => {}
            Msg::Activity(id, a) => {
                let skew = self.skew;
                self.net(Msg::Activity(id, a));
                self.skew = skew;
            }
            m => self.net(m),
        }
    }

    /// The threads of one machine as it just listed them; the other machines' stay.
    pub(super) fn replace_host(&mut self, host: Option<usize>, list: Vec<Thread>) {
        let peers = &self.peers;
        self.raw.retain(|t| owner(peers, &t.id) != host);
        self.raw.extend(list);
        // ripd tells the activity of every running thread again right after a thread list.
        self.act.retain(|k, _| owner(peers, k) != host);
        self.turn_base.retain(|k, _| owner(peers, k) != host);
        self.threads = super::tree(self.raw.clone());
        // A whole list is the new baseline of the sidebar, not news.
        self.side_track(false);
    }

    /// A peer's folders, newest thread first, and this machine's cwd as the last resort (the host
    /// may not have it, and says so).
    pub(super) fn dirs_of(&self, host: Option<usize>) -> Vec<String> {
        let mut all: Vec<&Thread> = self
            .raw
            .iter()
            .filter(|t| owner(&self.peers, &t.id) == host)
            .collect();
        all.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
        let mut dirs: Vec<String> = vec![];
        for d in all.iter().map(|t| &t.cwd).chain(std::iter::once(&self.cwd)) {
            if !d.is_empty() && !dirs.contains(d) {
                dirs.push(d.clone());
            }
        }
        dirs
    }

    /// Where the next new thread goes: a peer and the folder on it, or this session's own.
    pub(super) fn new_place(&self) -> (Option<usize>, String) {
        match &self.new_at {
            Some((i, d)) => (Some(*i), d.clone()),
            None => (None, self.cwd.clone()),
        }
    }

    /// What the layer of Home needs to offer a Host row: (name, answers) of every machine with the
    /// default first, the one new threads go to now, and each one's folders. `None` with only one
    /// machine.
    pub(super) fn host_choices(&self) -> Option<super::model::Hosts> {
        if self.peers.is_empty() {
            return None;
        }
        let list = std::iter::once((self.home_name.clone(), self.connected))
            .chain(self.peers.iter().map(|p| (p.name.clone(), p.up)))
            .collect();
        let dirs = std::iter::once(self.remote_dirs())
            .chain((0..self.peers.len()).map(|i| self.dirs_of(Some(i))))
            .collect();
        let at = self.new_at.as_ref().map_or(0, |(i, _)| i + 1);
        Some(super::model::Hosts {
            list,
            at,
            dir: self.new_at.as_ref().map(|(_, d)| d.clone()),
            dirs,
        })
    }
}
