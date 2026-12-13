//! One authenticated request at a time. Neither the socket nor the worker knows a vault path.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub(super) const LIMIT: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
type Token = [u8; 24];

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Frame {
    pub rev: u64,
    pub text: Option<String>,
    pub conflict: bool,
}

fn read_frame(r: &mut impl Read) -> io::Result<Frame> {
    let mut len = [0; 4];
    r.read_exact(&mut len)?;
    let size = u32::from_be_bytes(len) as usize;
    // JSON can escape one byte as six bytes.
    if size > LIMIT * 6 + 128 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0; size];
    r.read_exact(&mut buf)?;
    let frame: Frame = serde_json::from_slice(&buf)?;
    if frame.text.as_ref().is_some_and(|s| s.len() > LIMIT) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(frame)
}

fn write_frame(w: &mut impl Write, frame: &Frame) -> io::Result<()> {
    let buf = serde_json::to_vec(frame)?;
    w.write_all(&(buf.len() as u32).to_be_bytes())?;
    w.write_all(&buf)
}

fn parse(code: &str) -> Option<(u16, Token)> {
    let (port, secret) = code.trim().strip_prefix("plumo1:")?.split_once(':')?;
    let port = port.parse::<u16>().ok()?;
    if port < 1024 || secret.len() != 32 {
        return None;
    }
    Some((port, URL_SAFE_NO_PAD.decode(secret).ok()?.try_into().ok()?))
}

fn accept(listener: TcpListener, token: Token, stop: &AtomicBool) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((mut socket, peer)) if peer.ip().is_loopback() => {
                socket.set_nonblocking(false)?;
                socket.set_read_timeout(Some(Duration::from_millis(500)))?;
                let mut provided = [0; 24];
                if socket.read_exact(&mut provided).is_ok() && provided == token {
                    return Ok(socket); // Drop the listener before receiving any edits.
                }
            }
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(40));
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::ErrorKind::Interrupted.into())
}

pub(super) struct Link {
    pub incoming: mpsc::Receiver<Frame>,
    pub outgoing: mpsc::Sender<Frame>,
    pub stop: Arc<AtomicBool>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Link {
    pub fn host() -> io::Result<(String, Self)> {
        let mut token = [0; 24];
        OsRng.try_fill_bytes(&mut token).map_err(io::Error::other)?;
        let listener = TcpListener::bind((LOCAL, 0))?;
        let port = listener.local_addr()?.port();
        let code = format!("plumo1:{port}:{}", URL_SAFE_NO_PAD.encode(token));
        let link = Self::spawn(move |stop| accept(listener, token, stop))?;
        Ok((code, link))
    }

    pub fn join(code: &str) -> io::Result<Self> {
        let (port, token) = parse(code).ok_or(io::ErrorKind::InvalidInput)?;
        Self::spawn(move |_| {
            let mut socket = TcpStream::connect_timeout(&(LOCAL, port).into(), TIMEOUT)?;
            socket.set_write_timeout(Some(TIMEOUT))?;
            socket.write_all(&token)?;
            write_frame(&mut socket, &Frame::default())?;
            Ok(socket)
        })
    }

    fn spawn(
        connect: impl FnOnce(&AtomicBool) -> io::Result<TcpStream> + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, incoming) = mpsc::channel();
        let (outgoing, rx) = mpsc::channel::<Frame>();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        thread::Builder::new()
            .name("plumo-collab".into())
            .spawn(move || -> io::Result<()> {
                let mut socket = connect(&cancelled)?;
                socket.set_nodelay(true)?;
                socket.set_write_timeout(Some(TIMEOUT))?;
                socket.set_read_timeout(Some(TIMEOUT))?;
                while !cancelled.load(Ordering::Acquire) {
                    let frame = read_frame(&mut socket)?;
                    if tx.send(frame).is_err() {
                        break;
                    }
                    let Ok(reply) = rx.recv() else { break };
                    write_frame(&mut socket, &reply)?;
                    if reply.conflict {
                        break;
                    }
                }
                Ok(())
            })?;
        Ok(Self {
            incoming,
            outgoing,
            stop,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_rejects_bad_token_then_exchanges_temporary_text() {
        let (code, host) = Link::host().unwrap();
        let (port, mut token) = parse(&code).unwrap();
        token[0] ^= 1;
        let wrong =
            Link::join(&format!("plumo1:{port}:{}", URL_SAFE_NO_PAD.encode(token))).unwrap();
        assert!(matches!(
            wrong.incoming.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(host.incoming.try_recv().is_err());
        let guest = Link::join(&code).unwrap();
        assert_eq!(host.incoming.recv_timeout(TIMEOUT).unwrap().rev, 0);
        host.outgoing
            .send(Frame {
                rev: 1,
                text: Some("# 临时\n".into()),
                conflict: false,
            })
            .unwrap();
        let mut frame = guest.incoming.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(frame.text.as_deref(), Some("# 临时\n"));
        frame.text = Some("# 修改".into());
        guest.outgoing.send(frame).unwrap();
        assert_eq!(
            host.incoming.recv_timeout(TIMEOUT).unwrap().text.as_deref(),
            Some("# 修改")
        );
        drop(host);
        assert!(matches!(
            guest.incoming.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn rejects_addresses_and_oversize_frames() {
        assert!(parse("plumo1:example.org:8000:token").is_none());
        assert!(read_frame(&mut u32::MAX.to_be_bytes().as_slice()).is_err());
    }
}
