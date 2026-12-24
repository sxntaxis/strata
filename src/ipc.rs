use std::{
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

use serde::{Deserialize, Serialize};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

use crate::{command::CommandIntent, profile};

const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const UNIX_SOCKET_PATH_LIMIT: usize = 100;

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    id: u128,
    command: CommandIntent,
}

#[derive(Debug, Serialize, Deserialize)]
struct Response {
    id: u128,
    ok: bool,
    message: String,
}

pub(crate) struct CommandServer {
    listener: UnixListener,
    socket_path: PathBuf,
    bound_path: PathBuf,
}

impl CommandServer {
    pub(crate) fn bind() -> Result<Self, String> {
        let socket_path = socket_path();
        let bound_path = bind_path(&socket_path);
        remove_stale_socket(&socket_path, &bound_path)?;
        let listener = UnixListener::bind(&bound_path)
            .map_err(|error| format!("cannot bind profile control socket: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("cannot configure profile control socket: {error}"))?;
        // Windows has no unprivileged symlinks; clients connect to the bound path directly.
        #[cfg(unix)]
        if bound_path != socket_path {
            std::os::unix::fs::symlink(&bound_path, &socket_path).map_err(|error| {
                let _ = std::fs::remove_file(&bound_path);
                format!("cannot publish profile control socket: {error}")
            })?;
        }
        Ok(Self {
            listener,
            socket_path,
            bound_path,
        })
    }

    pub(crate) fn process_pending<F>(&self, mut handler: F) -> Result<(), String>
    where
        F: FnMut(CommandIntent) -> Result<String, String>,
    {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(600)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
                    let response = match read_request(&stream) {
                        // Another terminal only checking whether this runtime is alive.
                        Ok(None) => continue,
                        Ok(Some(request)) => response_for(request, &mut handler),
                        Err(error) => Response {
                            id: 0,
                            ok: false,
                            message: error,
                        },
                    };
                    write_response(&mut stream, &response)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }
}

impl Drop for CommandServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
        if self.bound_path != self.socket_path {
            let _ = std::fs::remove_file(&self.bound_path);
        }
    }
}

pub(crate) fn send(command: &CommandIntent) -> Result<Option<String>, String> {
    let path = bind_path(&socket_path());
    let mut stream = match UnixStream::connect(path) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::AddrNotAvailable
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.to_string()),
    };
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_millis(800)))
        .map_err(|error| error.to_string())?;
    let request = Request {
        id: request_id(),
        command: command.clone(),
    };
    let expected_response_id = request.id;
    let payload = serde_json::to_string(&request).map_err(|error| error.to_string())?;
    if payload.len() + 1 > MAX_MESSAGE_BYTES {
        return Err(format!("control request exceeds {MAX_MESSAGE_BYTES} bytes"));
    }
    let mut writer = BufWriter::new(&mut stream);
    writer
        .write_all(payload.as_bytes())
        .map_err(|error| error.to_string())?;
    writer.write_all(b"\n").map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())?;
    drop(writer);
    let response = read_response(&stream)?;
    if response.id != expected_response_id {
        return Err(format!(
            "control response ID mismatch: expected {expected_response_id}, received {}",
            response.id
        ));
    }
    if response.ok {
        Ok(Some(response.message))
    } else {
        Err(response.message)
    }
}

fn socket_path() -> PathBuf {
    profile::state_dir().join("runtime.sock")
}

fn bind_path(socket_path: &Path) -> PathBuf {
    if socket_path.as_os_str().len() < UNIX_SOCKET_PATH_LIMIT {
        return socket_path.to_path_buf();
    }
    std::env::temp_dir().join(format!("strata-runtime-{}.sock", profile::profile_id()))
}

fn remove_stale_socket(socket_path: &Path, bound_path: &Path) -> Result<(), String> {
    for path in [socket_path, bound_path] {
        match std::fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "cannot inspect profile control socket {}: {error}",
                    path.display()
                ));
            }
        }
        match UnixStream::connect(path) {
            Ok(_) => {
                return Err("another Strata runtime is already active for this profile".into());
            }
            Err(_) => std::fs::remove_file(path)
                .map_err(|error| format!("cannot remove stale control socket: {error}"))?,
        }
    }
    Ok(())
}

fn request_id() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

fn response_for<F>(request: Request, handler: &mut F) -> Response
where
    F: FnMut(CommandIntent) -> Result<String, String>,
{
    let result = handler(request.command);
    match result {
        Ok(message) => Response {
            id: request.id,
            ok: true,
            message,
        },
        Err(message) => Response {
            id: request.id,
            ok: false,
            message,
        },
    }
}

/// Reads one message, or `None` when the peer closed without sending anything.
fn read_json_line<T>(stream: &UnixStream) -> Result<Option<T>, String>
where
    T: for<'de> Deserialize<'de>,
{
    let mut line = String::new();
    let mut reader = BufReader::new(stream).take((MAX_MESSAGE_BYTES + 1) as u64);
    reader
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.len() > MAX_MESSAGE_BYTES {
        return Err(format!("control message exceeds {MAX_MESSAGE_BYTES} bytes"));
    }
    if !line.ends_with('\n') {
        return Err("control message is not newline-terminated".to_string());
    }
    serde_json::from_str(line.trim_end())
        .map(Some)
        .map_err(|error| error.to_string())
}

fn read_request(stream: &UnixStream) -> Result<Option<Request>, String> {
    read_json_line(stream)
}

fn read_response(stream: &UnixStream) -> Result<Response, String> {
    read_json_line(stream)?.ok_or_else(|| "runtime closed without a response".to_string())
}

fn write_response(stream: &mut UnixStream, response: &Response) -> Result<(), String> {
    let payload = serde_json::to_string(response).map_err(|error| error.to_string())?;
    if payload.len() + 1 > MAX_MESSAGE_BYTES {
        return Err(format!(
            "control response exceeds {MAX_MESSAGE_BYTES} bytes"
        ));
    }
    let mut writer = BufWriter::new(stream);
    writer
        .write_all(payload.as_bytes())
        .map_err(|error| error.to_string())?;
    writer.write_all(b"\n").map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn response_round_trip_preserves_request_id() {
        let (left, mut right) = UnixStream::pair().unwrap();
        let response = Response {
            id: 42,
            ok: true,
            message: "ok".to_string(),
        };
        write_response(&mut right, &response).unwrap();
        assert_eq!(read_response(&left).unwrap().id, 42);
    }

    #[test]
    fn oversized_control_message_is_rejected() {
        let (left, mut right) = UnixStream::pair().unwrap();
        right.write_all(&vec![b'a'; MAX_MESSAGE_BYTES + 1]).unwrap();
        right.write_all(b"\n").unwrap();
        let error = read_request(&left).unwrap_err();
        assert!(error.contains("exceeds"));
    }

    #[test]
    fn liveness_probe_is_not_a_request() {
        let (left, right) = UnixStream::pair().unwrap();
        drop(right);
        assert!(read_request(&left).unwrap().is_none());
    }

    #[test]
    fn stale_dangling_publication_symlink_is_removed() {
        let root = std::env::temp_dir().join(format!(
            "strata-ipc-dangling-{}-{}",
            std::process::id(),
            request_id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let socket_path = root.join("runtime.sock");
        let bound_path = root.join("missing-runtime.sock");
        std::os::unix::fs::symlink(&bound_path, &socket_path).unwrap();

        assert!(std::fs::symlink_metadata(&socket_path).is_ok());
        remove_stale_socket(&socket_path, &bound_path).unwrap();
        assert!(std::fs::symlink_metadata(&socket_path).is_err());

        std::fs::remove_dir_all(root).unwrap();
    }
}
