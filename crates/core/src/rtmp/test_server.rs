//! Servidor RTMP mínimo para tests: acepta la publicación y reenvía lo que
//! recibe. Lo usan los tests del repartidor en `core` y los del motor de cada
//! sistema (feature `test-support`).

use super::{ChunkReader, Message, write_chunks};
use crate::flv::Amf;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

/// Servidor RTMP mínimo: acepta la publicación y reenvía lo que recibe.
pub fn fake_server() -> (u16, mpsc::Receiver<Message>) {
    fake_server_with_pause(None)
}

pub fn fake_server_with_pause(resume: Option<mpsc::Receiver<()>>) -> (u16, mpsc::Receiver<Message>) {
    let (port, rx, _) = fake_publications(resume, 0);
    (port, rx)
}

/// Acepta `cuts + 1` publicaciones; las `cuts` primeras se cortan al recibir
/// la señal del emisor devuelto.
pub fn fake_publications(
    mut resume: Option<mpsc::Receiver<()>>, cuts: usize,
) -> (u16, mpsc::Receiver<Message>, mpsc::Sender<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    let (cut_tx, cut_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for publication in 0..=cuts {
            serve_publication(&listener, &tx, resume.take(), (publication < cuts).then_some(&cut_rx));
        }
    });
    (port, rx, cut_tx)
}

fn serve_publication(
    listener: &TcpListener, tx: &mpsc::Sender<Message>, mut resume: Option<mpsc::Receiver<()>>,
    cut: Option<&mpsc::Receiver<()>>,
) {
    // Una sonda HTTP local puede abrir el puerto antes que el emisor.
    // Sólo un saludo RTMP inicia la publicación que se comprueba aquí.
    let mut c0c1 = [0u8; 1537];
    let mut sock = loop {
        let (mut sock, _) = listener.accept().unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        if sock.read_exact(&mut c0c1[..1]).is_ok() && c0c1[0] == 3 {
            break sock;
        }
    };
    sock.read_exact(&mut c0c1[1..]).unwrap();
    let mut s = vec![3u8];
    s.extend_from_slice(&[0u8; 1536]);
    s.extend_from_slice(&c0c1[1..]);
    sock.write_all(&s).unwrap();
    let mut c2 = [0u8; 1536];
    sock.read_exact(&mut c2).unwrap();
    let mut reader = ChunkReader::default();
    let mut buf = [0u8; 64 * 1024];
    let reply = |sock: &mut std::net::TcpStream, values: &[Amf]| {
        let mut body = Vec::new();
        values.iter().for_each(|v| v.encode(&mut body));
        let mut out = Vec::new();
        write_chunks(&mut out, 3, 20, 0, 0, &body, 128);
        sock.write_all(&out).unwrap();
    };
    loop {
        let n = match sock.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        for msg in reader.feed(&buf[..n]).unwrap() {
            if msg.type_id == 20 {
                let cmd = crate::flv::amf_decode_all(&msg.payload);
                let name = cmd.first().and_then(Amf::as_str).unwrap_or_default().to_string();
                let txn = cmd.get(1).and_then(Amf::as_f64).unwrap_or(0.0);
                match name.as_str() {
                    "connect" => reply(&mut sock, &[Amf::str("_result"), Amf::Number(txn), Amf::Null, Amf::Null]),
                    "createStream" => {
                        reply(&mut sock, &[Amf::str("_result"), Amf::Number(txn), Amf::Null, Amf::Number(1.0)])
                    }
                    "publish" => {
                        let key = cmd.get(3).and_then(Amf::as_str).unwrap_or_default().to_string();
                        tx.send(Message { type_id: 0, stream_id: 0, timestamp: 0, payload: key.into_bytes() })
                            .ok();
                        reply(
                            &mut sock,
                            &[
                                Amf::str("onStatus"),
                                Amf::Number(0.0),
                                Amf::Null,
                                Amf::Object(vec![
                                    ("level".into(), Amf::str("status")),
                                    ("code".into(), Amf::str("NetStream.Publish.Start")),
                                ]),
                            ],
                        );
                        if let Some(resume) = resume.take() {
                            resume.recv_timeout(Duration::from_secs(10)).unwrap();
                        }
                    }
                    _ => {}
                }
            } else if matches!(msg.type_id, 8 | 9 | 18) {
                if tx.send(msg).is_err() || cut.is_some_and(|c| c.try_recv().is_ok()) { return; }
            }
        }
    }
}
