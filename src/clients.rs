//! OAuth clients and API keys of the user's own, read at run time.
//!
//! calzero carries one client: its own Google one, compiled into the
//! official packages. Whoever needs others brings them here instead of
//! building calzero again: a Workspace that blocks third-party apps and
//! trusts an Internal one of its organisation, a Microsoft Entra app for
//! Teams meetings, a Mapy.com key for address suggestions, a Google client
//! to use in place of calzero's. So every calzero is the same program and
//! updates itself alike, and nobody's Workspace is in a binary.
//!
//! They are given as `NAME=value` lines ([`NAMES`]; `calzero
//! --import-clients <file>`), kept in the system keyring as one item, and
//! read from there when calzero starts ([`load`]). The rest of the app asks
//! [`current`]. No message here quotes a value.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, LazyLock, RwLock};

use crate::auth::{self, ClientKind, OAuthClient, Workspace};
use crate::ms::auth::MsApp;
use crate::secrets::{self, RefreshToken, TokenStore};

const GOOGLE_ID: &str = "CALZERO_GOOGLE_CLIENT_ID";
const GOOGLE_SECRET: &str = "CALZERO_GOOGLE_CLIENT_SECRET";
const WORKSPACE_DOMAINS: &str = "CALZERO_GOOGLE_WORKSPACE_DOMAINS";
const WORKSPACE_NAME: &str = "CALZERO_GOOGLE_WORKSPACE_NAME";
const WORKSPACE_ID: &str = "CALZERO_GOOGLE_WORKSPACE_CLIENT_ID";
const WORKSPACE_SECRET: &str = "CALZERO_GOOGLE_WORKSPACE_CLIENT_SECRET";
const MS_CLIENT: &str = "CALZERO_MS_CLIENT_ID";
const MS_TENANT: &str = "CALZERO_MS_TENANT_ID";
const MAPY_KEY: &str = "CALZERO_MAPY_API_KEY";

/// Every name an import may give a value to.
pub const NAMES: [&str; 9] = [
    GOOGLE_ID,
    GOOGLE_SECRET,
    WORKSPACE_DOMAINS,
    WORKSPACE_NAME,
    WORKSPACE_ID,
    WORKSPACE_SECRET,
    MS_CLIENT,
    MS_TENANT,
    MAPY_KEY,
];

/// The user's own clients; none of them by default.
#[derive(Clone, Default)]
pub struct Clients {
    google: Option<OAuthClient>,
    workspace: Option<OAuthClient>,
    microsoft: Option<MsApp>,
    mapy: Option<String>,
    /// What they were read from, tidied up: what the keyring keeps.
    lines: String,
}

/// Names only: the values are secrets.
impl fmt::Debug for Clients {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Clients").field(&self.names()).finish()
    }
}

/// Why lines name no usable clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    /// The line (counted from 1) is not `NAME=value`.
    NotALine(usize),
    /// The line's name is none of [`NAMES`]; quoted only when it looks
    /// like a name, so a secret pasted in its place is not.
    Unknown(usize, Option<String>),
    /// The line gives a name a second value.
    Twice(usize, &'static str),
    /// These belong together and some of them are missing.
    Missing(Vec<&'static str>),
    /// No client at all.
    Empty,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Invalid::NotALine(at) => write!(f, "line {at} is not NAME=value"),
            Invalid::Unknown(at, Some(name)) => write!(f, "line {at}: unknown name {name}"),
            Invalid::Unknown(at, None) => write!(f, "line {at}: not a name calzero knows"),
            Invalid::Twice(at, name) => write!(f, "line {at}: {name} is there twice"),
            Invalid::Missing(names) => write!(f, "missing: {}", names.join(", ")),
            Invalid::Empty => f.write_str("no client in it"),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Invalid(Invalid),
    Keyring(secrets::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Invalid(e) => write!(f, "{e}"),
            Error::Keyring(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// Whether asking the keyring again by itself makes sense.
    pub fn may_pass(&self) -> bool {
        matches!(self, Error::Keyring(e) if e.may_pass())
    }
}

impl From<Invalid> for Error {
    fn from(e: Invalid) -> Self {
        Error::Invalid(e)
    }
}

impl From<secrets::Error> for Error {
    fn from(e: secrets::Error) -> Self {
        Error::Keyring(e)
    }
}

impl Clients {
    /// Reads `NAME=value` lines, as a shell's environment file has them:
    /// blank lines and `#` comments are skipped, `export` before a name and
    /// quotes around a value are dropped, an empty value is none.
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        let clients = Self::from_values(values(text, true)?)?;
        if clients.is_empty() {
            return Err(Invalid::Empty);
        }
        Ok(clients)
    }

    /// Reads what the keyring kept. A name a newer calzero added is passed
    /// over, so going back a version loses nothing else.
    fn parse_kept(text: &str) -> Result<Self, Invalid> {
        Self::from_values(values(text, false)?)
    }

    fn from_values(values: BTreeMap<&'static str, String>) -> Result<Self, Invalid> {
        let value = |name| values.get(name).cloned();
        // All of a group, or none of it.
        let group = |needed: &[&'static str], also: &[&'static str]| {
            let missing: Vec<_> = needed
                .iter()
                .filter(|n| !values.contains_key(**n))
                .copied()
                .collect();
            let any = missing.len() < needed.len() || also.iter().any(|n| values.contains_key(n));
            match (any, missing.is_empty()) {
                (false, _) => Ok(false),
                (true, true) => Ok(true),
                (true, false) => Err(Invalid::Missing(missing)),
            }
        };
        let mut clients = Self {
            mapy: value(MAPY_KEY),
            ..Self::default()
        };
        if group(&[GOOGLE_ID, GOOGLE_SECRET], &[])? {
            clients.google = value(GOOGLE_ID)
                .zip(value(GOOGLE_SECRET))
                .map(|(id, secret)| OAuthClient::new(id, secret));
        }
        if group(
            &[WORKSPACE_DOMAINS, WORKSPACE_ID, WORKSPACE_SECRET],
            &[WORKSPACE_NAME],
        )? {
            // A list of domains with none in it (`,`) is a missing one.
            let workspace = value(WORKSPACE_DOMAINS)
                .and_then(|d| Workspace::parse(value(WORKSPACE_NAME).as_deref(), &d))
                .ok_or(Invalid::Missing(vec![WORKSPACE_DOMAINS]))?;
            clients.workspace = value(WORKSPACE_ID)
                .zip(value(WORKSPACE_SECRET))
                .map(|(id, secret)| OAuthClient::for_workspace(workspace, id, secret));
        }
        if group(&[MS_CLIENT, MS_TENANT], &[])? {
            clients.microsoft = value(MS_CLIENT)
                .zip(value(MS_TENANT))
                .map(|(client, tenant)| MsApp::new(client, tenant));
        }
        clients.lines = values.iter().map(|(n, v)| format!("{n}={v}\n")).collect();
        Ok(clients)
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// What there is, for people: `Google`, `Example Workspace`, `Teams`,
    /// `Mapy.com`.
    pub fn names(&self) -> Vec<String> {
        let workspace = self.workspace().map(|w| format!("{} Workspace", w.name()));
        [
            self.google.is_some().then(|| "Google".to_owned()),
            workspace,
            self.microsoft.is_some().then(|| "Teams".to_owned()),
            self.mapy.is_some().then(|| "Mapy.com".to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The client that signs accounts of `kind` in: the user's own, for
    /// [`ClientKind::Google`] else the one this calzero carries.
    pub fn oauth(&self, kind: ClientKind) -> Result<OAuthClient, auth::Error> {
        match kind {
            ClientKind::Google => self.google.clone().or_else(OAuthClient::built_in),
            ClientKind::Workspace => self.workspace.clone(),
        }
        .ok_or(auth::Error::NotConfigured(kind))
    }

    /// The client `refresh`, the token of the account `email`, works with.
    /// A token refreshes only with the client that got it, and asked with
    /// another it looks revoked, so when that one is noted with it, it is
    /// looked for among all there are, calzero's own included, and no other
    /// is tried. A token of an older calzero gets the one that signs in
    /// accounts of its kind (`known`), or of its e-mail domain.
    pub fn of_token(
        &self,
        email: &str,
        known: Option<ClientKind>,
        refresh: &RefreshToken,
    ) -> Result<OAuthClient, auth::Error> {
        if let Some(id) = refresh.client_id() {
            let own = [&self.google, &self.workspace].into_iter().flatten();
            return own
                .cloned()
                .chain(OAuthClient::built_in())
                .find(|c| c.id() == id)
                .ok_or(auth::Error::OtherClient);
        }
        self.oauth(known.unwrap_or_else(|| ClientKind::for_account_with(email, self.workspace())))
    }

    /// The Workspace whose accounts sign in with a client of its own.
    pub fn workspace(&self) -> Option<&Workspace> {
        self.workspace.as_ref()?.workspace()
    }

    /// The Microsoft app Teams meetings are made with.
    pub fn microsoft(&self) -> Option<&MsApp> {
        self.microsoft.as_ref()
    }

    /// The key address suggestions are asked with.
    pub fn mapy_key(&self) -> Option<&str> {
        self.mapy.as_deref()
    }
}

/// The values in `NAME=value` lines; with `strict`, a name that is none of
/// [`NAMES`] is an error.
fn values(text: &str, strict: bool) -> Result<BTreeMap<&'static str, String>, Invalid> {
    let mut values = BTreeMap::new();
    for (at, line) in text.lines().enumerate().map(|(i, l)| (i + 1, l.trim())) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line.split_once('=').ok_or(Invalid::NotALine(at))?;
        let name = name.trim();
        let name = name.strip_prefix("export ").map_or(name, str::trim);
        let Some(known) = NAMES.into_iter().find(|n| *n == name) else {
            if strict {
                let named = name.starts_with("CALZERO_")
                    && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
                return Err(Invalid::Unknown(at, named.then(|| name.to_owned())));
            }
            continue;
        };
        let value = value.trim();
        let value = ['"', '\'']
            .into_iter()
            .find_map(|q| value.strip_prefix(q)?.strip_suffix(q))
            .unwrap_or(value);
        if !value.is_empty() && values.insert(known, value.to_owned()).is_some() {
            return Err(Invalid::Twice(at, known));
        }
    }
    Ok(values)
}

static CURRENT: LazyLock<RwLock<Arc<Clients>>> = LazyLock::new(RwLock::default);

/// The clients in use: none of the user's own until [`load`] has read them.
/// In memory, so the UI may ask at every frame.
pub fn current() -> Arc<Clients> {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Reads the user's own clients from the keyring and makes them
/// [`current`]. When they cannot be read, what was current stays: an
/// account's token works only with the client that got it, so nothing
/// should be asked with another one meanwhile.
pub async fn load() -> Result<Arc<Clients>, Error> {
    let kept = TokenStore::connect().await?.load_clients().await?;
    let clients = Arc::new(Clients::parse_kept(kept.as_deref().unwrap_or_default())?);
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = clients.clone();
    Ok(clients)
}

/// Keeps `clients` in the keyring in place of the ones there. A running
/// calzero reads them with [`load`].
pub async fn keep(clients: &Clients) -> Result<(), Error> {
    let keyring = TokenStore::connect().await?;
    Ok(keyring.store_clients(&clients.lines).await?)
}

/// Removes the user's own clients from the keyring. The accounts signed in
/// with them keep their tokens: importing the clients again brings them
/// back without a new sign-in.
pub async fn forget() -> Result<(), Error> {
    Ok(TokenStore::connect().await?.delete_clients().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &str = r#"
# Example's own
export CALZERO_GOOGLE_CLIENT_ID=own-id
CALZERO_GOOGLE_CLIENT_SECRET = "own-secret"
CALZERO_GOOGLE_WORKSPACE_DOMAINS='work.example, sub.work.example'
CALZERO_GOOGLE_WORKSPACE_NAME=Example
CALZERO_GOOGLE_WORKSPACE_CLIENT_ID=ws-id
CALZERO_GOOGLE_WORKSPACE_CLIENT_SECRET=ws=secret
CALZERO_MS_CLIENT_ID=ms-id
CALZERO_MS_TENANT_ID=ms-tenant
CALZERO_MAPY_API_KEY=mapy-key
"#;

    #[test]
    fn an_environment_file_names_the_clients() {
        let c = Clients::parse(ALL).unwrap();
        assert_eq!(
            c.names(),
            ["Google", "Example Workspace", "Teams", "Mapy.com"]
        );
        assert_eq!(c.oauth(ClientKind::Google).unwrap().id(), "own-id");
        let ws = c.oauth(ClientKind::Workspace).unwrap();
        assert_eq!((ws.id(), ws.kind()), ("ws-id", ClientKind::Workspace));
        assert!(c.workspace().unwrap().has_account("a@sub.work.example"));
        assert_eq!(c.microsoft().unwrap().client_id(), "ms-id");
        assert_eq!(c.mapy_key(), Some("mapy-key"));
    }

    #[test]
    fn the_keyring_gives_back_what_was_imported() {
        let c = Clients::parse(ALL).unwrap();
        assert!(
            c.lines
                .contains("CALZERO_GOOGLE_WORKSPACE_CLIENT_SECRET=ws=secret\n")
        );
        let again = Clients::parse_kept(&c.lines).unwrap();
        assert_eq!((again.names(), &again.lines), (c.names(), &c.lines));
        // Kept by a newer calzero: the rest is still read.
        let newer = format!("{}CALZERO_SOMETHING_NEW=x\n", c.lines);
        assert_eq!(Clients::parse_kept(&newer).unwrap().names(), c.names());
        // Nothing kept: none of the user's own.
        assert!(Clients::parse_kept("").unwrap().is_empty());
    }

    #[test]
    fn only_what_is_there_is_replaced() {
        let c = Clients::parse("CALZERO_MAPY_API_KEY=k\nCALZERO_MS_CLIENT_ID=\n").unwrap();
        assert_eq!(c.names(), ["Mapy.com"]);
        assert!(c.microsoft().is_none() && c.workspace().is_none());
        assert!(matches!(
            c.oauth(ClientKind::Workspace),
            Err(auth::Error::NotConfigured(ClientKind::Workspace))
        ));
        // calzero's own Google client, in a build that carries it.
        assert_eq!(
            c.oauth(ClientKind::Google).ok().map(|c| c.id().to_owned()),
            OAuthClient::built_in().map(|c| c.id().to_owned())
        );
    }

    #[test]
    fn a_token_gets_the_client_that_got_it_and_no_other() {
        let c = Clients::parse(ALL).unwrap();
        let id_of = |c: &Clients, email, known, refresh: &RefreshToken| {
            c.of_token(email, known, refresh).map(|c| c.id().to_owned())
        };
        let own = RefreshToken::new("r").issued_to("own-id");
        let work = Some(ClientKind::Workspace);
        assert_eq!(id_of(&c, "a@work.example", work, &own).unwrap(), "own-id");
        // Its client was replaced or removed: another of the same kind
        // would make it look revoked.
        let before = RefreshToken::new("r").issued_to("another-id");
        for clients in [&c, &Clients::default()] {
            let got = id_of(clients, "a@x.example", Some(ClientKind::Google), &before);
            assert!(matches!(got, Err(auth::Error::OtherClient)));
        }
        // Not noted (an older calzero): as its kind or its domain says.
        let old = RefreshToken::new("r");
        assert_eq!(id_of(&c, "a@x.example", work, &old).unwrap(), "ws-id");
        assert_eq!(id_of(&c, "a@work.example", None, &old).unwrap(), "ws-id");
        assert_eq!(id_of(&c, "a@x.example", None, &old).unwrap(), "own-id");
    }

    #[test]
    fn half_a_client_says_what_is_missing() {
        for (text, missing) in [
            ("CALZERO_GOOGLE_CLIENT_ID=x", vec![GOOGLE_SECRET]),
            ("CALZERO_MS_TENANT_ID=x", vec![MS_CLIENT]),
            (
                "CALZERO_GOOGLE_WORKSPACE_NAME=x",
                vec![WORKSPACE_DOMAINS, WORKSPACE_ID, WORKSPACE_SECRET],
            ),
            (
                "CALZERO_GOOGLE_WORKSPACE_DOMAINS=,\nCALZERO_GOOGLE_WORKSPACE_CLIENT_ID=x\n\
                 CALZERO_GOOGLE_WORKSPACE_CLIENT_SECRET=y",
                vec![WORKSPACE_DOMAINS],
            ),
        ] {
            assert_eq!(
                Clients::parse(text).unwrap_err(),
                Invalid::Missing(missing),
                "{text}"
            );
        }
        assert_eq!(Clients::parse("# nothing\n").unwrap_err(), Invalid::Empty);
    }

    #[test]
    fn what_does_not_read_is_named_without_its_value() {
        let said = |text: &str| Clients::parse(text).unwrap_err().to_string();
        assert_eq!(said("\nGOCSPX-hush"), "line 2 is not NAME=value");
        assert_eq!(
            said("CALZERO_GOOGLE_CLIENT=hush"),
            "line 1: unknown name CALZERO_GOOGLE_CLIENT"
        );
        // A secret where the name should be stays out of the message.
        assert_eq!(said("GOCSPX-hush=x"), "line 1: not a name calzero knows");
        let twice = said("CALZERO_MAPY_API_KEY=hush\nCALZERO_MAPY_API_KEY=hush");
        assert_eq!(twice, "line 2: CALZERO_MAPY_API_KEY is there twice");
        let shown = format!("{:?}", Clients::parse(ALL).unwrap());
        for hidden in ["own-id", "secret", "ms-", "mapy-key"] {
            assert!(!shown.contains(hidden), "{shown}");
        }
    }
}
