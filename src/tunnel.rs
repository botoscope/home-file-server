//! An SSH tunnel to the mailbox service.
//!
//! When the mailbox is not published at an address, the home server reaches
//! it through SSH: it signs in on the server with a key or a password and
//! forwards a port of this computer (loopback only, chosen by Windows) to
//! the address where the mailbox listens on the server, usually
//! `127.0.0.1:8787`. The requests to the mailbox then go to that local port.
//!
//! The key of the server is remembered at the first connection and checked
//! at every later one: a server that suddenly shows another key is refused.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{decode_secret_key, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use tokio::net::TcpListener;

/// How the home server proves who it is.
#[derive(Clone, PartialEq, Eq)]
pub enum Auth {
    /// A private key with its passphrase, if it has one. The key is read
    /// from the file at `path` on this computer, unless `text` holds a key
    /// the caller keeps itself.
    Key { path: String, text: Option<String>, passphrase: Option<String> },
    Password(String),
}

/// Everything needed to open the tunnel.
#[derive(Clone, PartialEq, Eq)]
pub struct Params {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
    /// Where the mailbox listens, seen from the server.
    pub target_host: String,
    pub target_port: u16,
    /// The fingerprint of the server key seen before, if any.
    pub known_key: Option<String>,
}

/// Why the tunnel could not be opened: a short code for the settings page
/// and details for the log.
pub struct Fault {
    pub code: &'static str,
    pub detail: String,
}

fn fault(code: &'static str, detail: impl std::fmt::Display) -> Fault {
    Fault { code, detail: detail.to_string() }
}

/// An open tunnel. Dropping it closes the connection to the server, with
/// every request that is travelling through it.
pub struct Tunnel {
    /// The local port that leads to the mailbox.
    pub port: u16,
    /// SHA-256 fingerprint of the key the server showed.
    pub server_key: String,
    session: Arc<Handle<ServerCheck>>,
    closed: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Tunnel {
    pub fn alive(&self) -> bool {
        !self.closed.load(Ordering::Relaxed) && !self.session.is_closed()
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Remembers the key the server shows and refuses a key that differs from
/// the one seen before.
struct ServerCheck {
    known: Option<String>,
    shown: Arc<Mutex<Option<String>>>,
}

impl client::Handler for ServerCheck {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        let same = self.known.as_ref().is_none_or(|known| *known == fingerprint);
        *self.shown.lock().unwrap_or_else(|e| e.into_inner()) = Some(fingerprint);
        Ok(same)
    }
}

/// True for a text that has the frame of a private key file. A public key,
/// a certificate or any other file is told apart before it is stored.
pub fn looks_like_private_key(text: &str) -> bool {
    let text = text.trim_start();
    (text.starts_with("-----BEGIN ") && text.contains("PRIVATE KEY-----")) || text.starts_with("PuTTY-User-Key-File-")
}

/// What the home server signs in with, made ready before anything goes
/// over the network: a key file that cannot be read costs the server no
/// failed connection.
enum Proof {
    Key(Arc<PrivateKey>),
    Password(String),
}

fn prepare(auth: &Auth) -> Result<Proof, Fault> {
    match auth {
        Auth::Key { path, text, passphrase } => {
            let (text, origin) = match text {
                Some(text) => (text.clone(), "the stored key".to_string()),
                None => (std::fs::read_to_string(path).map_err(|e| fault("mailbox_ssh_key_file", format!("{path}: {e}")))?, path.clone()),
            };
            let key = decode_secret_key(&text, passphrase.as_deref()).map_err(|e| {
                let locked = matches!(e, russh::keys::Error::KeyIsEncrypted) || passphrase.is_some();
                fault(if locked { "mailbox_ssh_key_locked" } else { "mailbox_ssh_key_bad" }, format!("{origin}: {e}"))
            })?;
            Ok(Proof::Key(Arc::new(key)))
        }
        Auth::Password(password) => Ok(Proof::Password(password.clone())),
    }
}

async fn sign_in(session: &mut Handle<ServerCheck>, user: &str, proof: Proof) -> Result<(), Fault> {
    let refused = || fault("mailbox_ssh_auth", format!("the server refused the sign-in of \"{user}\""));
    let broke = |e: russh::Error| fault("mailbox_ssh_unreachable", format!("the connection broke during sign-in: {e}"));
    match proof {
        Proof::Key(key) => {
            // An RSA key is used with the strongest signature the server takes.
            let hash = if key.algorithm().is_rsa() { session.best_supported_rsa_hash().await.map_err(broke)?.flatten() } else { None };
            let result = session.authenticate_publickey(user, PrivateKeyWithHashAlg::new(key, hash)).await.map_err(broke)?;
            if result.success() {
                Ok(())
            } else {
                Err(refused())
            }
        }
        Proof::Password(password) => {
            let result = session.authenticate_password(user, password.as_str()).await.map_err(broke)?;
            if result.success() {
                return Ok(());
            }
            // Some servers take the password only as an answer to a
            // question. Asked only where the server offers that way: one
            // more refused try is one more step towards a ban.
            let offered = matches!(&result, russh::client::AuthResult::Failure { remaining_methods, .. } if remaining_methods.contains(&russh::MethodKind::KeyboardInteractive));
            if !offered {
                return Err(refused());
            }
            let mut answer = session.authenticate_keyboard_interactive_start(user, None).await.map_err(broke)?;
            for _ in 0..3 {
                match answer {
                    KeyboardInteractiveAuthResponse::Success => return Ok(()),
                    KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                        let replies = prompts.iter().map(|_| password.clone()).collect();
                        answer = session.authenticate_keyboard_interactive_respond(replies).await.map_err(broke)?;
                    }
                    _ => break,
                }
            }
            Err(refused())
        }
    }
}

/// Connects, signs in and starts forwarding a local port to the mailbox.
pub async fn open(params: &Params) -> Result<Tunnel, Fault> {
    let proof = prepare(&params.auth)?;
    let mut config = client::Config::default();
    config.nodelay = true;
    // A dead connection is noticed within a minute.
    config.keepalive_interval = Some(Duration::from_secs(15));
    config.keepalive_max = 3;
    let config = Arc::new(config);
    let shown = Arc::new(Mutex::new(None));
    let check = ServerCheck { known: params.known_key.clone(), shown: shown.clone() };
    let connecting = client::connect(config, (params.host.as_str(), params.port), check);
    let connected = tokio::time::timeout(Duration::from_secs(15), connecting).await;
    let server_key = || shown.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut session = match connected {
        Ok(Ok(session)) => session,
        Ok(Err(e)) => {
            // The handshake stops when the key check says no.
            return Err(match (server_key(), &params.known_key) {
                (Some(now), Some(known)) if now != *known => {
                    fault("mailbox_ssh_host_changed", format!("the server showed the key {now}, before it was {known}"))
                }
                _ => fault("mailbox_ssh_unreachable", format!("{}:{}: {e}", params.host, params.port)),
            });
        }
        Err(_) => return Err(fault("mailbox_ssh_unreachable", format!("{}:{}: no answer in 15 seconds", params.host, params.port))),
    };
    let server_key = server_key().unwrap_or_default();

    tokio::time::timeout(Duration::from_secs(30), sign_in(&mut session, &params.user, proof))
        .await
        .map_err(|_| fault("mailbox_ssh_unreachable", "the sign-in took longer than 30 seconds"))??;

    // One connection right away: a server that does not allow forwarding,
    // or has no mailbox at that address, is found out now and not later.
    let probe = session
        .channel_open_direct_tcpip(params.target_host.as_str(), u32::from(params.target_port), "127.0.0.1", 0)
        .await
        .map_err(|e| fault("mailbox_ssh_forward", format!("{}:{} on the server: {e}", params.target_host, params.target_port)))?;
    let _ = probe.close().await;

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.map_err(|e| fault("mailbox_ssh_unreachable", format!("no local port: {e}")))?;
    let port = listener.local_addr().map_err(|e| fault("mailbox_ssh_unreachable", e))?.port();
    let closed = Arc::new(AtomicBool::new(false));
    let flag = closed.clone();
    let session = Arc::new(session);
    let forwarding = session.clone();
    let (target_host, target_port) = (params.target_host.clone(), u32::from(params.target_port));
    let task = tokio::spawn(async move {
        let mut watch = tokio::time::interval(Duration::from_secs(1));
        // The forwarded connections live and end with this task.
        let mut connections = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = watch.tick() => {
                    if forwarding.is_closed() {
                        break;
                    }
                }
                Some(_) = connections.join_next() => {}
                accepted = listener.accept() => {
                    let Ok((mut socket, peer)) = accepted else { break };
                    let _ = socket.set_nodelay(true);
                    let session = forwarding.clone();
                    let host = target_host.clone();
                    connections.spawn(async move {
                        let Ok(channel) = session.channel_open_direct_tcpip(host, target_port, "127.0.0.1", u32::from(peer.port())).await else {
                            return;
                        };
                        let mut remote = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut socket, &mut remote).await;
                    });
                }
            }
        }
        flag.store(true, Ordering::Relaxed);
    });
    Ok(Tunnel { port, server_key, session, closed, task })
}
