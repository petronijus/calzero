//! Phase 0 spike: store, read and delete a refresh token in the real
//! Secret Service keyring through `chronos::secrets`, on GPUI's own
//! background executor (no second async runtime).
//!
//!   cargo run --example keyring_spike
//!
//! Uses the account `keyring-spike@example.invalid` and a dummy token, and
//! deletes the item again at the end; the real accounts are never touched.

use chronos::secrets::{RefreshToken, TokenStore};
use gpui_kit::*;

const ACCOUNT: &str = "keyring-spike@example.invalid";

fn main() {
    gpui_kit::application().run(|cx| {
        cx.spawn(async move |cx| {
            let result = cx
                .background_spawn(async {
                    let store = TokenStore::connect().await?;
                    let dummy = RefreshToken::new("dummy-token-for-the-keyring-spike");
                    store.store(ACCOUNT, &dummy).await?;
                    let read = store.load(ACCOUNT).await?;
                    store.delete(ACCOUNT).await?;
                    let after = store.load(ACCOUNT).await?;
                    Ok::<_, chronos::secrets::Error>((read == Some(dummy), after.is_none()))
                })
                .await;
            match result {
                Ok((round_trip, deleted)) => {
                    println!("round trip ok: {round_trip}, deleted again: {deleted}");
                }
                Err(e) => println!("keyring error: {e}"),
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
