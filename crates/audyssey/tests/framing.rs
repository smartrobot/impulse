//! Synthetic framing and round-trip wire tests for the Audyssey :1256 protocol.
use avrcal_audyssey::Packet;

#[test]
fn send_and_receive_packets_round_trip_with_checksum() {
    let send = Packet::request("ENTER_AUDY", b"");
    let encoded = send.encode().unwrap();
    assert_eq!(encoded[0], b'T');
    let decoded = Packet::decode(&encoded).unwrap();
    assert_eq!(decoded.header, b'T');
    assert_eq!(decoded.command, "ENTER_AUDY");
    assert_eq!(decoded.params, b"");

    let recv = Packet {
        header: b'R',
        cur_seq: 0,
        last_seq: 0,
        command: "SET_COEFDT".into(),
        cipher: 0,
        params: br#"{"Comm":"ACK"}"#.to_vec(),
    };
    let encoded_r = recv.encode().unwrap();
    assert_eq!(encoded_r[0], b'R');
    let decoded_r = Packet::decode(&encoded_r).unwrap();
    assert_eq!(decoded_r, recv);
}
