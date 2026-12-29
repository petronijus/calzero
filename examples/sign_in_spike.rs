//! Phase 0 spike: sign a real Google account in through `calzero::auth`, on
//! GPUI's executors, and prove the tokens work.
//!
//!   just sign-in-spike [google|workspace]
//!
//! Opens Google's consent page in the browser, waits for the redirect,
//! stores the refresh token in the keyring under the account's e-mail (as
//! the app will), refreshes an access token once and lists the account's
//! calendars. Prints the account, the scopes it is missing and how many
//! calendars it sees per access role; never a token.

use std::collections::BTreeMap;
use std::time::Duration;

use calzero::auth::{self, ClientKind, OAuthClient, SignIn};
use calzero::secrets::TokenStore;
use gpui_kit::*;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// How long the user has to finish the consent screen.
const CONSENT_TIMEOUT: Duration = Duration::from_secs(300);

struct Summary {
    email: String,
    hosted_domain: Option<String>,
    missing_scopes: Vec<&'static str>,
    calendars_by_role: BTreeMap<String, usize>,
}

async fn run(client: OAuthClient, sign_in: SignIn) -> Result<Summary, BoxError> {
    let tokens = sign_in.finish(CONSENT_TIMEOUT).await?;
    let email = tokens.identity.email.clone();

    let store = TokenStore::connect().await?;
    store.store(&email, &tokens.refresh).await?;

    // Prove the stored refresh token works, then use the fresh access token.
    let stored = store
        .load(&email)
        .await?
        .ok_or("the refresh token was not found in the keyring after storing it")?;
    let access = auth::refresh(&client, &stored).await?;

    let token = access.expose().to_owned();
    let list: serde_json::Value = blocking::unblock(move || {
        ureq::get("https://www.googleapis.com/calendar/v3/users/me/calendarList?maxResults=250")
            .header("Authorization", &format!("Bearer {token}"))
            .call()?
            .body_mut()
            .read_json::<serde_json::Value>()
    })
    .await?;
    let mut calendars_by_role = BTreeMap::new();
    for item in list["items"].as_array().into_iter().flatten() {
        let role = item["accessRole"].as_str().unwrap_or("unknown").to_owned();
        *calendars_by_role.entry(role).or_insert(0) += 1;
    }

    Ok(Summary {
        email,
        hosted_domain: tokens.identity.hosted_domain.clone(),
        missing_scopes: tokens.missing_scopes(),
        calendars_by_role,
    })
}

fn main() {
    let kind = match std::env::args().nth(1).as_deref() {
        Some("google") | None => ClientKind::Google,
        Some("workspace") => ClientKind::Workspace,
        Some(other) => {
            eprintln!("unknown account kind {other:?}; use `google` or `workspace`");
            std::process::exit(2);
        }
    };
    let clients = match async_io::block_on(calzero::clients::load()) {
        Ok(clients) => clients,
        Err(e) => {
            eprintln!("your own OAuth clients could not be read: {e}");
            std::process::exit(1);
        }
    };
    let client = match clients.oauth(kind) {
        Ok(client) => client,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let sign_in = match SignIn::start(client.clone(), None) {
        Ok(sign_in) => sign_in,
        Err(e) => {
            eprintln!("cannot start the sign-in: {e}");
            std::process::exit(1);
        }
    };

    gpui_kit::application().run(move |cx| {
        println!("Signing in ({kind}). Opening Google's consent page in the browser.");
        println!("If no browser opens, open this URL:\n{}\n", sign_in.url());
        cx.open_url(sign_in.url());

        cx.spawn(async move |cx| {
            match cx.background_spawn(run(client, sign_in)).await {
                Ok(s) => {
                    println!("signed in: {}", s.email);
                    println!(
                        "workspace domain: {}",
                        s.hosted_domain
                            .as_deref()
                            .unwrap_or("none (consumer account)")
                    );
                    println!("refresh token: stored in the keyring, refresh works");
                    if s.missing_scopes.is_empty() {
                        println!("scopes: everything granted");
                    } else {
                        println!("scopes not granted: {}", s.missing_scopes.join(", "));
                    }
                    let total: usize = s.calendars_by_role.values().sum();
                    println!("calendars: {total} {:?}", s.calendars_by_role);
                }
                Err(e) => println!("sign-in failed: {e}"),
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
