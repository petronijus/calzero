//! Who an e-mail address is, as each People source of an account says:
//! the name and whether a photo came with it (never the photo's address).
//!
//!   cargo run --example identify_spike -- <account> <e-mail>…

use calzero::auth::OAuthClient;
use calzero::google::GoogleCalendar;
use calzero::people::Source;
use calzero::secrets::TokenStore;
use calzero::store::Store;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: identify_spike <account> <e-mail>…");
        std::process::exit(2);
    }
    if let Err(e) = async_io::block_on(run(&args[0], &args[1..])) {
        eprintln!("identify spike failed: {e}");
        std::process::exit(1);
    }
}

async fn run(account: &str, emails: &[String]) -> Result<(), BoxError> {
    let keyring = TokenStore::connect().await?;
    calzero::clients::load().await?;
    // The client each account signed in with, as the app's store keeps it.
    let known = Store::open_read_only(&Store::default_path()?)
        .and_then(|s| s.account_clients())
        .unwrap_or_default();
    let refresh = keyring.load(account).await?.ok_or("no refresh token")?;
    let client = OAuthClient::for_account(account, known.get(account).map(|c| c.kind), &refresh)?;
    let mut api = GoogleCalendar::connect(client, refresh);
    for source in [Source::Directory, Source::Contacts, Source::OtherContacts] {
        for email in emails {
            match api.identify(source, email).await {
                Ok(Some(p)) => println!(
                    "{source:?} {email}: name {}, photo {}",
                    p.name.is_some(),
                    p.photo.is_some()
                ),
                Ok(None) => println!("{source:?} {email}: not found"),
                Err(e) => println!("{source:?} {email}: {e}"),
            }
        }
    }
    Ok(())
}
