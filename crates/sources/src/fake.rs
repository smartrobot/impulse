//! A fake receiver for the Audyssey protocol (TCP), for tests of anything
//! built on [`crate::audyssey_mic`]. It answers each command as the wire spec
//! describes and records every command it receives.

use avrcal_audyssey::{Framer, Packet};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn resp(command: &str, params: &[u8], cur: u8, last: u8) -> Vec<u8> {
    let mut name = command.as_bytes().to_vec();
    name.resize(10, 0);
    let size = 1 + 2 + 2 + 10 + 1 + 2 + params.len() + 1;
    let mut p = vec![b'R'];
    p.extend_from_slice(&(size as u16).to_be_bytes());
    p.extend_from_slice(&[cur, last]);
    p.extend_from_slice(&name);
    p.push(0);
    p.extend_from_slice(&(params.len() as u16).to_be_bytes());
    p.extend_from_slice(params);
    p.push(avrcal_audyssey::packet::checksum(&p));
    p
}

fn ack(cmd: &str) -> Vec<u8> {
    resp(cmd, br#"{"Comm":"ACK"}"#, 0, 0)
}

/// A response whose sample k (after ResponseCoef 2.0) equals `id_value + k`
/// (FL 1000, C 2000, FR 3000, others 4000).
fn response_bytes(id: &str) -> Vec<u8> {
    let base = match id { "FL" => 1000.0, "C" => 2000.0, "FR" => 3000.0, _ => 4000.0 };
    (0..16384).flat_map(|k| ((base + k as f32) / 2.0).to_le_bytes()).collect()
}

/// The fake's behaviour. Every received command is logged as
/// `"<COMMAND> <params>"`.
#[derive(Clone)]
pub struct AudysseyFake {
    /// The GET_AVRSTS reply.
    pub status: Value,
    /// `SpConnect` per START_CHNL code (default "S").
    pub connect: Vec<(&'static str, &'static str)>,
    /// `Polarity` reported for FL ("N" or "R").
    pub polarity_fl: &'static str,
    /// Close the connection when the n-th (1-based) occurrence of this
    /// command arrives, after logging it.
    pub drop_on: Option<(&'static str, usize)>,
    /// Wait this long before answering this command (a slow receiver).
    pub delay_on: Option<(&'static str, std::time::Duration)>,
    pub log: Arc<Mutex<Vec<String>>>,
}

impl AudysseyFake {
    /// These channels, all connected, mic in, sub mode "N/A".
    pub fn new(channels: &[&str]) -> Self {
        let chs: Vec<Value> = channels.iter().map(|c| json!({ *c: "S" })).collect();
        Self {
            status: Self::status(true, Value::Array(chs), "N/A"),
            connect: Vec::new(),
            polarity_fl: "N",
            drop_on: None,
            delay_on: None,
            log: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// A GET_AVRSTS reply.
    pub fn status(mic: bool, chs: Value, mode: &str) -> Value {
        json!({"HPPlug":false,"Mic":mic,"BTTXStatus":false,"ChSetup":chs,"SWSetup":{"SWNum":1,"SWMode":mode,"SWLayout":"N/A"}})
    }

    /// The first word of each logged line.
    pub fn commands(log: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
        log.lock().unwrap().iter().map(|l| l.split(' ').next().unwrap_or("").to_string()).collect()
    }

    /// Listen on 127.0.0.1 and serve one connection at a time (a restart
    /// reconnects). Returns the port.
    pub async fn serve(self) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let f = self;
        tokio::spawn(async move {
            let mut seen: std::collections::HashMap<String, usize> = Default::default();
            while let Ok((mut s, _)) = l.accept().await {
                let mut framer = Framer::default();
                let mut buf = [0u8; 4096];
                'conn: loop {
                    let n = match s.read(&mut buf).await { Ok(0) | Err(_) => break, Ok(n) => n };
                    framer.push(&buf[..n]);
                    while let Ok(Some(frame)) = framer.next_frame() {
                        let p = Packet::decode(&frame).unwrap();
                        let params = String::from_utf8_lossy(&p.params).to_string();
                        f.log.lock().unwrap().push(format!("{} {params}", p.command));
                        let count = seen.entry(p.command.clone()).or_default();
                        *count += 1;
                        if f.drop_on.is_some_and(|(c, n)| c == p.command && n == *count) {
                            break 'conn;
                        }
                        if let Some((c, d)) = f.delay_on
                            && c == p.command
                        {
                            tokio::time::sleep(d).await;
                        }
                        let replies: Vec<Vec<u8>> = match p.command.as_str() {
                            "GET_AVRINF" => vec![resp("GET_AVRINF", br#"{"Ifver":"00.08","DType":"Float","CoefWaitTime":{"Init":0,"Final":15000},"ADC":2.115,"SysDelay":171,"EQType":"MultEQXT32","SWLvlMatch":true,"LFC":true}"#, 0, 0)],
                            "GET_AVRSTS" => vec![resp("GET_AVRSTS", f.status.to_string().as_bytes(), 0, 0)],
                            "START_CHNL" => {
                                let code = serde_json::from_str::<Value>(&params).unwrap()["Channel"].as_str().unwrap().to_string();
                                let connect = f.connect.iter().find(|c| c.0 == code).map(|c| c.1).unwrap_or("S");
                                let pol = if code == "FL" { f.polarity_fl } else { "N" };
                                let report = json!({"Comm":"ACK","SpConnect":connect,"Polarity":pol,"Distance":343,"ResponseCoef":2.0});
                                vec![resp("START_CHNL", br#"{"Comm":"INPROGRESS"}"#, 0, 0), resp("START_CHNL", br#"{"Comm":"INPROGRESS"}"#, 0, 0), resp("START_CHNL", report.to_string().as_bytes(), 0, 0)]
                            }
                            "GET_RESPON" => {
                                let id = serde_json::from_str::<Value>(&params).unwrap()["ChData"].as_str().unwrap().to_string();
                                let data = response_bytes(&id);
                                let last = (data.len() / 512 - 1) as u8;
                                data.chunks(512).enumerate().map(|(i, c)| resp("GET_RESPON", c, i as u8, last)).collect()
                            }
                            "START_LVLM" => vec![
                                resp("START_LVLM", br#"{"Comm":"ACK","SPLValue":"1D1A"}"#, 0, 0),
                                resp("START_LVLM", br#"{"Comm":"ACK","SPLValue":"1D4C"}"#, 0, 0),
                                resp("START_LVLM", br#"{"Comm":"ACK","SPLValue":"1D7E"}"#, 0, 0),
                            ],
                            other => vec![ack(other)],
                        };
                        for r in replies {
                            if s.write_all(&r).await.is_err() {
                                break 'conn;
                            }
                        }
                    }
                }
            }
        });
        port
    }
}
