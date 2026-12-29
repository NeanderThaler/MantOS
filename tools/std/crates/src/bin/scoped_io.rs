use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

fn main() {
    let mut args = std::env::args();
    args.next();
    let path = args.next().expect("JSON input path");
    let peer = args.next();
    let count = crossbeam_utils::thread::scope(|scope| {
        scope
            .spawn(|_| {
                let input = std::fs::read_to_string(&path).unwrap();
                let value: serde_json::Value = serde_json::from_str(&input).unwrap();
                let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .unwrap();
                let error = socket.recv(&mut [0; 1]).unwrap_err();
                assert!(matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ));
                if let Some(peer) = peer.as_deref() {
                    let vector: Vec<u64> = value["numbers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|number| number.as_u64().unwrap())
                        .collect();
                    let mut counts: HashMap<u64, usize> = HashMap::new();
                    for number in &vector {
                        *counts.entry(*number).or_insert(0) += 1;
                    }
                    assert_eq!(counts.values().sum::<usize>(), vector.len());
                    for number in &vector {
                        assert!(*counts.get(number).unwrap() > 0);
                    }
                    let peer: SocketAddr = peer.parse().unwrap();
                    assert!(peer.is_ipv4());
                    socket.connect(peer).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    assert_eq!(socket.send(b"ping").unwrap(), 4);
                    let mut response = [0; 5];
                    let received = socket.recv(&mut response).unwrap();
                    assert_eq!(&response[..received], b"pong");
                    println!("live I/O ok");
                }
                value["numbers"].as_array().unwrap().len()
            })
            .join()
            .unwrap()
    })
    .unwrap();
    println!("scoped I/O ok {count}");
}
