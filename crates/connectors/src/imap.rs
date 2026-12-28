//! Read-only IMAP4 over verified implicit TLS. No plaintext login path.
use super::*;
use mail_parser::MessageParser;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
mod tests;
mod trust;

const DEADLINE: Duration = Duration::from_secs(25);
const MAX_MESSAGE: usize = 1024 * 1024;
const MAX_LINES: usize = 512 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
    password: String,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.username.zeroize();
        self.password.zeroize();
    }
}

pub(super) struct Mailbox {
    host: String,
    login: Login,
    private_roots: Option<RootCertStore>,
    #[cfg(test)]
    fixture: Option<std::net::SocketAddr>,
}

fn quote(value: &str) -> Result<Zeroizing<String>> {
    if value.is_empty()
        || value.len() > 4096
        || !value.is_ascii()
        || value.chars().any(char::is_control)
    {
        return Err(Error::InvalidInput);
    }
    let mut out = Zeroizing::new(String::from("\""));
    for c in value.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Ok(out)
}

impl Mailbox {
    pub(super) fn new(endpoint: &str, credential: &str) -> Result<Self> {
        validate_native_endpoint("imap", endpoint)?;
        let address = endpoint
            .trim_end_matches('/')
            .strip_prefix("imaps://")
            .ok_or(Error::InvalidInput)?;
        let host = address.strip_suffix(":993").unwrap_or(address).to_owned();
        let login: Login = serde_json::from_str(credential).map_err(|_| Error::InvalidInput)?;
        quote(&login.username)?;
        quote(&login.password)?;
        let private_roots = trust::for_host(&host, std::env::var_os("OPENEMPLOYEE_IMAP_TRUST"))?;
        Ok(Self {
            host,
            login,
            private_roots,
            #[cfg(test)]
            fixture: None,
        })
    }

    async fn connect(&self) -> Result<Session<'_, TlsStream<TcpStream>>> {
        let roots = self.private_roots.clone().unwrap_or_else(|| {
            RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
        });
        let remote = (self.host.as_str(), 993);
        #[cfg(test)]
        let remote = self
            .fixture
            .map_or(remote, |addr| ("127.0.0.1", addr.port()));
        #[expect(
            deprecated,
            reason = "Keep the Core reqwest and SQLx ring backend until a coordinated TLS provider migration"
        )]
        let provider = tokio_rustls::rustls::crypto::ring::default_provider();
        let config = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|_| Error::Unavailable)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from(self.host.clone()).map_err(|_| Error::InvalidInput)?;
        let socket = TcpStream::connect(remote)
            .await
            .map_err(|_| Error::Unavailable)?;
        let tls = TlsConnector::from(Arc::new(config))
            .connect(name, socket)
            .await
            .map_err(|_| Error::Unavailable)?;
        Session::login(tls, &self.login).await
    }

    pub(super) async fn discover(&self, cursor: Option<&str>) -> Result<Page<Collection>> {
        if cursor.is_some() {
            return Err(Error::InvalidInput);
        }
        timeout(DEADLINE, async { self.connect().await?.discover().await })
            .await
            .map_err(|_| Error::Unavailable)?
    }
    pub(super) async fn scan(
        &self,
        collection: &str,
        cursor: Option<&str>,
    ) -> Result<Page<Document>> {
        let name = mailbox_name(collection)?;
        let start = cursor.map(|s| Position::open(s, collection)).transpose()?;
        timeout(DEADLINE, async {
            self.connect().await?.scan(collection, &name, start).await
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }
    pub(super) async fn read(&self, collection: &str, id: &str) -> Result<Document> {
        let name = mailbox_name(collection)?;
        let (generation, uid) = message_key(id)?;
        timeout(DEADLINE, async {
            let mut session = self.connect().await?;
            if session.examine(&name).await? != generation {
                return Err(Error::CursorExpired);
            }
            session.fetch(collection, generation, uid).await
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }

    pub(super) async fn departure(&self, collection: &str, id: &str) -> Result<()> {
        let name = mailbox_name(collection)?;
        let (generation, uid) = message_key(id)?;
        timeout(DEADLINE, async {
            self.connect()
                .await?
                .departure(&name, generation, uid)
                .await
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    scope: String,
    generation: u32,
    first: u32,
    previous: [u32; 4],
}

impl Position {
    fn open(cursor: &str, collection: &str) -> Result<Self> {
        let saved: Self =
            serde_json::from_str(cursor.strip_prefix("imap:1:").ok_or(Error::CursorExpired)?)
                .map_err(|_| Error::CursorExpired)?;
        if saved.scope != revision(&[collection])
            || saved.generation == 0
            || saved.first == 0
            || saved.previous[0] < saved.first
            || saved.previous.windows(2).any(|ids| ids[0] >= ids[1])
        {
            return Err(Error::CursorExpired);
        }
        Ok(saved)
    }
}

fn mailbox_name(col: &str) -> Result<String> {
    let name = if col == "INBOX" {
        col.into()
    } else {
        object::key(col.strip_prefix("m.").ok_or(Error::InvalidInput)?)?
    };
    quote(&name)?;
    Ok(name)
}
fn number(value: &str) -> Result<u32> {
    value
        .parse()
        .ok()
        .filter(|n: &u32| *n > 0 && n.to_string() == value)
        .ok_or(Error::InvalidInput)
}
fn message_key(value: &str) -> Result<(u32, u32)> {
    let (gen_id, uid) = value.split_once(':').ok_or(Error::InvalidInput)?;
    Ok((number(gen_id)?, number(uid)?))
}

struct Reply {
    lines: Vec<String>,
    literal: Option<(String, Vec<u8>)>,
}

fn search_reply(reply: Reply) -> Result<Vec<u32>> {
    let mut found = None;
    for line in reply.lines {
        let mut tokens = line.split_ascii_whitespace();
        if tokens.next() != Some("*") {
            return Err(Error::Malformed);
        }
        let kind = tokens.next().ok_or(Error::Malformed)?;
        if kind.eq_ignore_ascii_case("SEARCH") {
            if found.is_some() {
                return Err(Error::Malformed);
            }
            let mut ids = tokens
                .map(|v| number(v).map_err(|_| Error::Malformed))
                .collect::<Result<Vec<_>>>()?;
            ids.sort_unstable();
            if ids.windows(2).any(|ids| ids[0] == ids[1]) {
                return Err(Error::Malformed);
            }
            found = Some(ids);
        } else if kind.parse::<u32>().is_ok() || kind.eq_ignore_ascii_case("OK") {
            // Unsolicited mailbox updates may invalidate the result.
            return Err(Error::CursorExpired);
        } else {
            return Err(Error::Malformed);
        }
    }
    found.ok_or(Error::Malformed)
}
struct Session<'a, S> {
    stream: BufReader<S>,
    counter: u8,
    login: &'a Login,
}

impl<'a, S: AsyncRead + AsyncWrite + Unpin> Session<'a, S> {
    async fn login(stream: S, login: &'a Login) -> Result<Self> {
        let mut session = Self {
            stream: BufReader::new(stream),
            counter: 0,
            login,
        };
        let greeting = session.line(8192).await?;
        if !greeting.to_ascii_uppercase().starts_with("* OK ") {
            return Err(Error::Denied);
        }
        let user = quote(&login.username)?;
        let pass = quote(&login.password)?;
        let cmd = Zeroizing::new(format!("LOGIN {} {}", user.as_str(), pass.as_str()));
        session.command(&cmd, false).await?;
        Ok(session)
    }
    async fn line(&mut self, limit: usize) -> Result<String> {
        let mut bytes = Vec::new();
        let n = (&mut self.stream)
            .take(limit as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(|_| Error::Unavailable)?;
        if n == 0 {
            return Err(Error::Unavailable);
        }
        if n > limit {
            return Err(Error::ResponseTooLarge);
        }
        if !bytes.ends_with(b"\r\n") {
            return Err(Error::Malformed);
        }
        bytes.truncate(n - 2);
        String::from_utf8(bytes).map_err(|_| Error::Malformed)
    }

    async fn command(&mut self, cmd: &str, allow_literal: bool) -> Result<Reply> {
        self.counter = self.counter.checked_add(1).ok_or(Error::Malformed)?;
        let tag = format!("OE{:03}", self.counter);
        let wire = Zeroizing::new(format!("{tag} {cmd}\r\n"));
        self.stream
            .get_mut()
            .write_all(wire.as_bytes())
            .await
            .map_err(|_| Error::Unavailable)?;
        self.stream
            .get_mut()
            .flush()
            .await
            .map_err(|_| Error::Unavailable)?;
        let mut reply = Reply {
            lines: Vec::new(),
            literal: None,
        };
        let mut remaining = MAX_LINES;
        for _ in 0..1024 {
            let line = self.line(remaining).await?;
            remaining = remaining
                .checked_sub(line.len() + 2)
                .ok_or(Error::ResponseTooLarge)?;
            if let Some(status) = line.strip_prefix(&tag).and_then(|s| s.strip_prefix(' ')) {
                return match status
                    .split_ascii_whitespace()
                    .next()
                    .map(str::to_ascii_uppercase)
                    .as_deref()
                {
                    Some("OK") => Ok(reply),
                    Some("NO")
                        if cmd.starts_with("LOGIN ")
                            && status.split_ascii_whitespace().nth(1).is_some_and(|code| {
                                code.eq_ignore_ascii_case("[AUTHENTICATIONFAILED]")
                            }) =>
                    {
                        Err(Error::LoginRejected)
                    }
                    Some("NO") => Err(Error::Denied),
                    _ => Err(Error::Malformed),
                };
            }
            if line.to_ascii_uppercase().starts_with("* BYE") {
                return Err(Error::Unavailable);
            }
            if !line.starts_with("* ") {
                return Err(Error::Malformed);
            }
            if let Some((prefix, len)) = line.strip_suffix('}').and_then(|s| s.rsplit_once('{')) {
                if !allow_literal
                    || reply.literal.is_some()
                    || !prefix.to_ascii_uppercase().contains(" FETCH (")
                {
                    return Err(Error::Malformed);
                }
                let len = len.parse::<usize>().map_err(|_| Error::Malformed)?;
                if len > MAX_MESSAGE {
                    return Err(Error::ResponseTooLarge);
                }
                let mut bytes = vec![0u8; len];
                self.stream
                    .read_exact(&mut bytes)
                    .await
                    .map_err(|_| Error::Unavailable)?;
                let suffix = self.line(8192).await?;
                if !suffix.ends_with(')') {
                    return Err(Error::Malformed);
                }
                reply.literal = Some((format!("{prefix}{suffix}"), bytes));
            } else {
                reply.lines.push(line);
            }
        }
        Err(Error::ResponseTooLarge)
    }

    async fn discover(&mut self) -> Result<Page<Collection>> {
        let reply = self.command("LIST \"\" \"*\"", false).await?;
        let mut items = Vec::new();
        for line in reply.lines {
            if !line.to_ascii_uppercase().starts_with("* LIST ") {
                continue;
            }
            let (flags, tail) = line.split_once(") ").ok_or(Error::Malformed)?;
            if flags.to_ascii_uppercase().contains("\\NOSELECT") {
                continue;
            }
            let (_, name) = tail.split_once(' ').ok_or(Error::Malformed)?;
            let name = if name.starts_with('"') {
                name.strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .ok_or(Error::Malformed)?
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\")
            } else {
                name.to_owned()
            };
            quote(&name)?;
            if name.contains(&self.login.password) {
                return Err(Error::Malformed);
            }
            let id = if name.eq_ignore_ascii_case("INBOX") {
                "INBOX".into()
            } else {
                format!("m.{}", object::id(&name)?)
            };
            items.push(Collection { id, name });
            if items.len() > 500 {
                return Err(Error::ResponseTooLarge);
            }
        }
        Ok(Page { items, next: None })
    }
    async fn examine(&mut self, name: &str) -> Result<u32> {
        let reply = self
            .command(&format!("EXAMINE {}", quote(name)?.as_str()), false)
            .await?;
        let mut generation = None;
        for line in reply.lines {
            if let Some(tail) = line.to_ascii_uppercase().strip_prefix("* OK [UIDVALIDITY ") {
                let (n, _) = tail.split_once(']').ok_or(Error::Malformed)?;
                if generation
                    .replace(number(n).map_err(|_| Error::Malformed)?)
                    .is_some()
                {
                    return Err(Error::Malformed);
                }
            }
        }
        generation.ok_or(Error::Malformed)
    }

    async fn departure(&mut self, name: &str, generation: u32, uid: u32) -> Result<()> {
        if self.examine(name).await? != generation {
            return Err(Error::CursorExpired);
        }
        // Only a positive deleted-flag search under this UIDVALIDITY can
        // confirm exclusion. Expunge, hidden messages and silence cannot.
        for filter in ["DELETED", "UNDELETED"] {
            let ids = search_reply(
                self.command(&format!("UID SEARCH {filter} UID {uid}"), false)
                    .await?,
            )?;
            if ids.is_empty() {
                continue;
            }
            if ids != [uid] {
                return Err(Error::Malformed);
            }
            return if filter == "DELETED" {
                Ok(())
            } else {
                Err(Error::CursorExpired)
            };
        }
        Err(Error::Missing)
    }

    async fn scan(
        &mut self,
        collection: &str,
        name: &str,
        cursor: Option<Position>,
    ) -> Result<Page<Document>> {
        let generation = self.examine(name).await?;
        if cursor.as_ref().is_some_and(|s| s.generation != generation) {
            return Err(Error::CursorExpired);
        }
        let mut first = cursor.as_ref().map_or(1, |s| s.first);
        let reply = self
            .command(&format!("UID SEARCH UNDELETED UID {first}:*"), false)
            .await?;
        let mut uids = search_reply(reply)?;
        uids.retain(|&v| v >= first);
        if let Some(saved) = cursor {
            // UID SEARCH already returns all matching UIDs in the interval.
            // Compare the prior page before issuing the next body request.
            if !uids.starts_with(&saved.previous) || uids.len() == 4 {
                return Err(Error::CursorExpired);
            }
            first = saved.previous[3]
                .checked_add(1)
                .ok_or(Error::CursorExpired)?;
            uids.drain(..4);
        }
        let next = if uids.len() > 4 {
            let saved = Position {
                scope: revision(&[collection]),
                generation,
                first,
                previous: [uids[0], uids[1], uids[2], uids[3]],
            };
            Some(format!(
                "imap:1:{}",
                serde_json::to_string(&saved).map_err(|_| Error::Malformed)?
            ))
        } else {
            None
        };
        let mut items = Vec::new();
        for uid in uids.into_iter().take(4) {
            items.push(self.fetch(collection, generation, uid).await?);
        }
        Ok(Page { items, next })
    }
    async fn fetch(&mut self, collection: &str, generation: u32, uid: u32) -> Result<Document> {
        let response = self
            .command(&format!("UID FETCH {uid} (UID FLAGS BODY.PEEK[])"), true)
            .await?;
        let (meta, raw) = response.literal.ok_or(Error::Missing)?;
        let upper = meta.to_ascii_uppercase();
        let tokens = upper
            .split(|c: char| c.is_ascii_whitespace() || matches!(c, '(' | ')'))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let mut identifiers = tokens.windows(2).filter(|v| v[0] == "UID").map(|v| v[1]);
        if identifiers.next() != Some(uid.to_string().as_str())
            || identifiers.next().is_some()
            || !tokens.contains(&"BODY[]")
            || !tokens.contains(&"FLAGS")
        {
            return Err(Error::Malformed);
        }
        if tokens.contains(&"\\DELETED") {
            return Err(Error::Missing);
        }
        let msg = MessageParser::default()
            .parse(raw.as_slice())
            .ok_or(Error::Malformed)?;
        let title = msg.subject().unwrap_or("(no subject)");
        let part = msg
            .text_part(0)
            .or_else(|| msg.html_part(0))
            .filter(|p| p.is_text())
            .ok_or(Error::Unsupported)?;
        let body = part.text_contents().ok_or(Error::Malformed)?;
        let text = if part.is_text_html() {
            html::visible(body)?
        } else {
            body.to_owned()
        };
        if [title, text.as_str()]
            .iter()
            .any(|s| s.contains('\0') || s.contains(&self.login.password))
        {
            return Err(Error::Malformed);
        }
        let id = format!("{generation}:{uid}");
        Ok(Document {
            revision: revision(&[collection, &id, title, &text]),
            id,
            collection: collection.into(),
            title: title.into(),
            text,
            updated_at: msg
                .date()
                .and_then(|t| DateTime::from_timestamp(t.to_timestamp(), 0)),
            url: None,
            access: Access::Revalidate,
        })
    }
}
