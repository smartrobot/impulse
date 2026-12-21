//! Read-only: `cargo run -p avrcal-audyssey --example info -- 192.168.1.87`
use avrcal_audyssey::{AudysseyClient, DEFAULT_PORT};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let host = std::env::args().nth(1).expect("host");
    let mut c = AudysseyClient::connect(&host, DEFAULT_PORT).await?;
    println!("GET_AVRINF {}", c.get_avr_info().await?);
    println!("GET_AVRSTS {}", c.get_avr_status().await?);
    Ok(())
}
