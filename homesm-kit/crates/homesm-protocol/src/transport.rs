//! The local transport: a WebSocket on a Unix socket, where the socket's
//! permissions and the peer's user id are the authentication; on Windows,
//! where HomeSM runs only as a test build on a developer's PC, a named pipe
//! that accepts local clients only.
//!
//! An endpoint is a string: a socket path, or a pipe name `\\.\pipe\...`.
//! The module listens; the core connects.

use std::io;
use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::MAX_FRAME;

pub fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
}

/// What the core reads one module's messages into at first. The buffer
/// grows as far as the largest message needs and keeps that room for the
/// connection's life; the WebSocket library's own 128 KiB, filled at once,
/// grew to 512 KiB for a module whose messages are 40 KB (`calsync`, its
/// index of 200 occurrences a calendar).
pub const CORE_READ_BUFFER: usize = 16 * 1024;

/// The endpoint of module `id` under the core's runtime folder.
pub fn endpoint_for(runtime_dir: &Path, id: &str) -> String {
    #[cfg(unix)]
    {
        runtime_dir
            .join("modules")
            .join(format!("{id}.sock"))
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(windows)]
    {
        // Pipe names are global on the machine: tell installations apart by
        // a short hash of the runtime folder.
        let mut h: u32 = 2_166_136_261;
        for b in runtime_dir.to_string_lossy().bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(16_777_619);
        }
        format!(r"\\.\pipe\homesm-{h:08x}-{id}")
    }
}

/// The folder of the developer modules' sockets under the core's runtime
/// folder, apart from the folder of HomeSM's own modules' sockets
/// (module-protocol.md, "A developer module"). On Windows there is no
/// folder: the endpoints are pipes.
pub fn developer_dir(runtime_dir: &Path) -> std::path::PathBuf {
    runtime_dir.join("developer")
}

/// The endpoint of the developer module `id`: a socket in
/// [`developer_dir`], or on Windows a pipe whose name no module of HomeSM's
/// own can have, since an id holds no hyphen.
pub fn developer_endpoint_for(runtime_dir: &Path, id: &str) -> String {
    #[cfg(unix)]
    {
        developer_dir(runtime_dir)
            .join(format!("{id}.sock"))
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(windows)]
    {
        endpoint_for(runtime_dir, &format!("developer-{id}"))
    }
}

#[cfg(unix)]
pub type ServerStream = tokio::net::UnixStream;
#[cfg(windows)]
pub type ServerStream = tokio::net::windows::named_pipe::NamedPipeServer;
#[cfg(unix)]
pub type ClientStream = tokio::net::UnixStream;
#[cfg(windows)]
pub type ClientStream = tokio::net::windows::named_pipe::NamedPipeClient;

/// The module's side: waits for the core. On Unix its socket file is taken
/// away when it is dropped, as a program that stops in order does, so that
/// the core finds no socket there; one left by a crash refuses the core's
/// connection. On Windows the pipe goes with its last handle.
pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    /// The socket's path and the file it bound (device and inode): only that
    /// file is taken away, never one another program bound there since.
    #[cfg(unix)]
    bound: (std::path::PathBuf, Option<(u64, u64)>),
    #[cfg(windows)]
    name: String,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl Listener {
    pub fn bind(endpoint: &str) -> io::Result<Listener> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = Path::new(endpoint);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            // A socket left by a module that stopped is replaced.
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            let inner = tokio::net::UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
            Ok(Listener {
                inner,
                bound: (path.to_path_buf(), file_of(path)),
            })
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .max_instances(4)
                .create(endpoint)?;
            Ok(Listener {
                name: endpoint.to_owned(),
                next,
            })
        }
    }

    /// The next connection. On Unix, a peer whose user id is neither ours
    /// nor `allowed_uid` is refused.
    pub async fn accept(&mut self, allowed_uid: Option<u32>) -> io::Result<ServerStream> {
        #[cfg(unix)]
        {
            loop {
                let (stream, _) = self.inner.accept().await?;
                let peer = stream.peer_cred()?.uid();
                let own = nix::unistd::getuid().as_raw();
                if peer == own || Some(peer) == allowed_uid || peer == 0 {
                    return Ok(stream);
                }
                tracing_refused(peer);
            }
        }
        #[cfg(windows)]
        {
            let _ = allowed_uid;
            use tokio::net::windows::named_pipe::ServerOptions;
            self.next.connect().await?;
            let fresh = ServerOptions::new()
                .reject_remote_clients(true)
                .max_instances(4)
                .create(&self.name)?;
            Ok(std::mem::replace(&mut self.next, fresh))
        }
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        let (path, file) = &self.bound;
        if file.is_some() && file_of(path) == *file {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The device and inode of the file at `path`, when there is one.
#[cfg(unix)]
fn file_of(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(unix)]
fn tracing_refused(uid: u32) {
    eprintln!("module socket: refused a connection from user {uid}");
}

/// The core's side: connects to a module.
pub async fn connect(endpoint: &str) -> io::Result<ClientStream> {
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(endpoint).await
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        const ERROR_PIPE_BUSY: i32 = 231;
        for _ in 0..50 {
            match ClientOptions::new().open(endpoint) {
                Ok(c) => return Ok(c),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the module's pipe stayed busy",
        ))
    }
}

/// Opens the WebSocket as the client (the core).
pub async fn ws_client<S>(stream: S) -> io::Result<WebSocketStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let config = ws_config().read_buffer_size(CORE_READ_BUFFER);
    let (ws, _) = tokio_tungstenite::client_async_with_config("ws://module/", stream, Some(config))
        .await
        .map_err(io::Error::other)?;
    Ok(ws)
}

/// Accepts the WebSocket as the server (the module).
pub async fn ws_server<S>(stream: S) -> io::Result<WebSocketStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tokio_tungstenite::accept_async_with_config(stream, Some(ws_config()))
        .await
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test(flavor = "current_thread")]
    async fn module_and_core_talk() {
        let dir = std::env::temp_dir().join(format!("homesm-transport-{}", homesm_base::ids::random(6)));
        let endpoint = endpoint_for(&dir, "test");
        let mut listener = Listener::bind(&endpoint).unwrap();
        let server = async {
            let s = listener.accept(None).await.unwrap();
            let mut ws = ws_server(s).await.unwrap();
            let msg = ws.next().await.unwrap().unwrap();
            ws.send(msg).await.unwrap();
        };
        let client = async {
            let c = connect(&endpoint).await.unwrap();
            let mut ws = ws_client(c).await.unwrap();
            ws.send(Message::text("hello")).await.unwrap();
            let back = ws.next().await.unwrap().unwrap();
            assert_eq!(back.into_text().unwrap().as_str(), "hello");
        };
        tokio::join!(server, client);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A listener that stops in order takes its socket file away; one bound
    /// at the same path since keeps its own.
    #[cfg(unix)]
    #[test]
    fn a_listener_takes_its_socket_away_when_it_stops() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _in = runtime.enter();
        let dir = std::env::temp_dir().join(format!("homesm-transport-{}", homesm_base::ids::random(6)));
        let endpoint = endpoint_for(&dir, "gone");
        let listener = Listener::bind(&endpoint).unwrap();
        assert!(Path::new(&endpoint).exists());
        drop(listener);
        assert!(!Path::new(&endpoint).exists(), "the socket is taken away");
        // An old listener whose path a newer one took leaves the newer one's socket.
        let old = Listener::bind(&endpoint).unwrap();
        let new = Listener::bind(&endpoint).unwrap();
        drop(old);
        assert!(Path::new(&endpoint).exists(), "the newer one's socket stays");
        drop(new);
        assert!(!Path::new(&endpoint).exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
