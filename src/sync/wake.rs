//! The network coming back and the machine waking from sleep, as a poll
//! of every account at once: without them an account that was offline
//! waits out its backoff (up to five minutes) before it shows what
//! changed meanwhile.
//!
//! Both come from the system bus: NetworkManager's `StateChanged` (a
//! state of full connectivity after one without it) and logind's
//! `PrepareForSleep(false)` (the machine woke up). Without a system bus,
//! NetworkManager or logind there is nothing to hear, and polling goes on
//! as it would.

use std::num::NonZeroUsize;

use async_channel::Sender;
use futures_lite::StreamExt as _;
use zbus::{Connection, MessageStream};

use super::poller::Command;
use super::schedule::Target;

/// NetworkManager's state with full (global) connectivity
/// (`NM_STATE_CONNECTED_GLOBAL`).
const CONNECTED_GLOBAL: u32 = 70;

const NETWORK_RULE: &str = "type='signal',sender='org.freedesktop.NetworkManager',\
     path='/org/freedesktop/NetworkManager',interface='org.freedesktop.NetworkManager',\
     member='StateChanged'";
const SLEEP_RULE: &str = "type='signal',sender='org.freedesktop.login1',\
     path='/org/freedesktop/login1',interface='org.freedesktop.login1.Manager',\
     member='PrepareForSleep'";

/// Whether NetworkManager going from `before` to `now` means the network
/// came back. `before` is unknown for the first signal heard, which is
/// still a change (NetworkManager signals only changes): full
/// connectivity then is the network coming back.
pub fn came_back(before: Option<u32>, now: u32) -> bool {
    now >= CONNECTED_GLOBAL && before.is_none_or(|b| b < CONNECTED_GLOBAL)
}

/// Listens until `commands` closes (the poller is gone) or the bus does;
/// each time the network comes back or the machine wakes, every account
/// is polled. Runs on a background executor.
pub async fn watch<T, C>(commands: Sender<Command<T, C>>) {
    let Ok(bus) = Connection::system().await else {
        return;
    };
    let queue = NonZeroUsize::new(16);
    let (Ok(network), Ok(sleep)) = (
        MessageStream::for_match_rule(NETWORK_RULE, &bus, queue).await,
        MessageStream::for_match_rule(SLEEP_RULE, &bus, queue).await,
    ) else {
        return;
    };
    let mut state: Option<u32> = None;
    // Either signal, in the order they come.
    let mut signals = network.map(|m| (true, m)).or(sleep.map(|m| (false, m)));
    while let Some((from_network, message)) = signals.next().await {
        let Ok(message) = message else {
            continue;
        };
        let poll = if from_network {
            let Ok(now) = message.body().deserialize::<u32>() else {
                continue;
            };
            let back = came_back(state, now);
            state = Some(now);
            back
        } else {
            // `true` before sleeping, `false` after waking.
            matches!(message.body().deserialize::<bool>(), Ok(false))
        };
        if poll && commands.send(Command::PollNow(Target::All)).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_connectivity_after_less_is_coming_back() {
        // 20 disconnected, 50 local, 60 site, 70 global.
        assert!(came_back(Some(20), 70));
        assert!(came_back(Some(60), 70));
        assert!(!came_back(Some(70), 70), "no change");
        assert!(!came_back(Some(20), 60), "not online yet");
        assert!(!came_back(Some(70), 20), "going away");
        assert!(came_back(None, 70));
    }
}
