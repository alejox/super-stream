//! Cliente WebSocket mínimo (RFC 6455) sobre el mismo TLS que la API de Twitch:
//! sólo texto, sin extensiones. Suficiente para los chats que no son IRC (Kick).

use crate::i18n::tr;
use anyhow::{Context, Result, anyhow, bail};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// Un mensaje de texto no ocupa tanto: lo que pase de aquí es un error.
const MAX_MESSAGE: usize = 4 * 1024 * 1024;

pub enum Incoming {
    Text(String),
    Closed,
}

pub struct WebSocket {
    stream: rustls::StreamOwned<rustls::ClientConnection, TcpStream>,
    /// Bytes recibidos que aún no forman una trama completa.
    pending: Vec<u8>,
    /// Trozos de un mensaje fragmentado.
    partial: Vec<u8>,
}

impl WebSocket {
    /// Abre `wss://host[:puerto]/ruta`. Después, cada `read` espera como mucho `poll`.
    pub fn connect(url: &str, poll: Duration) -> Result<Self> {
        let rest = url.strip_prefix("wss://").ok_or_else(|| anyhow!("{}", tr("Sólo se admiten URLs wss", "Only wss URLs are supported")))?;
        let (authority, path) = rest.find('/').map(|ix| rest.split_at(ix)).unwrap_or((rest, "/"));
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().context(tr("Puerto inválido", "Invalid port"))?),
            None => (authority, 443),
        };
        let mut stream = crate::twitch::http::tls_connect(host, port, Duration::from_secs(10))?;
        let mut key = [0u8; 16];
        getrandom::fill(&mut key).map_err(|e| anyhow!("getrandom: {e}"))?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Super Stream/{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            env!("CARGO_PKG_VERSION"),
            base64(&key)
        );
        stream.write_all(request.as_bytes())?;
        stream.flush()?;
        let mut head = Vec::new();
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(ix) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                break ix + 4;
            }
            if head.len() > 64 * 1024 {
                bail!("{}", tr("Respuesta del WebSocket demasiado larga", "WebSocket response too long"));
            }
            match stream.read(&mut chunk)? {
                0 => bail!("{}", tr("El servidor cerró la conexión", "The server closed the connection")),
                n => head.extend_from_slice(&chunk[..n]),
            }
        };
        let status = String::from_utf8_lossy(&head[..end]);
        let first = status.lines().next().unwrap_or_default();
        if first.split_whitespace().nth(1) != Some("101") {
            bail!("{}", trf!("El WebSocket no se abrió ({first})", "The WebSocket did not open ({first})"));
        }
        stream.sock.set_read_timeout(Some(poll))?;
        Ok(Self { stream, pending: head[end..].to_vec(), partial: Vec::new() })
    }

    pub fn send_text(&mut self, text: &str) -> Result<()> {
        self.send(0x1, text.as_bytes())
    }

    fn send(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        let frame = encode_frame(opcode, payload)?;
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        Ok(())
    }

    /// El siguiente mensaje, o `None` si no llega nada en el plazo de `connect`.
    pub fn read(&mut self) -> Result<Option<Incoming>> {
        loop {
            while let Some((frame, used)) = decode_frame(&self.pending)? {
                self.pending.drain(..used);
                match frame.opcode {
                    0x0..=0x2 => {
                        self.partial.extend_from_slice(&frame.payload);
                        if self.partial.len() > MAX_MESSAGE {
                            bail!("{}", tr("Mensaje del WebSocket demasiado largo", "WebSocket message too long"));
                        }
                        if frame.fin {
                            let data = std::mem::take(&mut self.partial);
                            return Ok(Some(Incoming::Text(String::from_utf8_lossy(&data).into_owned())));
                        }
                    }
                    0x8 => {
                        let _ = self.send(0x8, &[]);
                        return Ok(Some(Incoming::Closed));
                    }
                    0x9 => self.send(0xA, &frame.payload)?,
                    _ => {}
                }
            }
            let mut chunk = [0u8; 16 * 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Ok(Some(Incoming::Closed)),
                Ok(n) => self.pending.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {
                    return Ok(None);
                }
                Err(e) => return Err(anyhow!(e).context(tr("Conexión perdida", "Connection lost"))),
            }
        }
    }
}

struct Frame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

/// Una trama completa del principio de `data` y los bytes que ocupa.
fn decode_frame(data: &[u8]) -> Result<Option<(Frame, usize)>> {
    if data.len() < 2 {
        return Ok(None);
    }
    let (fin, opcode) = (data[0] & 0x80 != 0, data[0] & 0x0F);
    let masked = data[1] & 0x80 != 0;
    let (len, mut at) = match data[1] & 0x7F {
        126 if data.len() >= 4 => (u16::from_be_bytes([data[2], data[3]]) as usize, 4),
        127 if data.len() >= 10 => {
            let len = u64::from_be_bytes(data[2..10].try_into().unwrap_or_default());
            (usize::try_from(len).unwrap_or(usize::MAX), 10)
        }
        126 | 127 => return Ok(None),
        n => (n as usize, 2),
    };
    if len > MAX_MESSAGE {
        bail!("{}", tr("Trama del WebSocket demasiado larga", "WebSocket frame too long"));
    }
    let mask = if masked {
        let Some(mask) = data.get(at..at + 4) else { return Ok(None) };
        at += 4;
        Some([mask[0], mask[1], mask[2], mask[3]])
    } else {
        None
    };
    let Some(payload) = data.get(at..at + len) else { return Ok(None) };
    let mut payload = payload.to_vec();
    if let Some(mask) = mask {
        payload.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
    }
    Ok(Some((Frame { fin, opcode, payload }, at + len)))
}

/// Trama del cliente: siempre enmascarada (RFC 6455 §5.3).
fn encode_frame(opcode: u8, payload: &[u8]) -> Result<Vec<u8>> {
    let mut frame = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => frame.push(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    let mut mask = [0u8; 4];
    getrandom::fill(&mut mask).map_err(|e| anyhow!("getrandom: {e}"))?;
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    Ok(frame)
}

fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        assert_eq!(base64(b"hola mundo!!"), "aG9sYSBtdW5kbyEh");
        assert_eq!(base64(&[0xFF; 16]), "/////////////////////w==");
        for len in [0, 5, 125, 126, 300, 70_000] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let frame = encode_frame(0x1, &payload).unwrap();
            let (decoded, used) = decode_frame(&frame).unwrap().unwrap();
            assert_eq!((decoded.fin, decoded.opcode, used), (true, 0x1, frame.len()));
            assert_eq!(decoded.payload, payload);
            // A medias no hay trama todavía.
            assert!(decode_frame(&frame[..frame.len() - 1]).unwrap().is_none() || len == 0);
        }
        // Del servidor llegan sin máscara.
        let (frame, used) = decode_frame(&[0x81, 0x02, b'h', b'i', 0x89]).unwrap().unwrap();
        assert_eq!((frame.payload.as_slice(), used), (&b"hi"[..], 4));
    }
}
