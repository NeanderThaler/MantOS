use std::net::UdpSocket;
use std::time::Duration;

fn main() {
    let path = std::env::args().nth(1).expect("JSON input path");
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
                assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
                value["numbers"].as_array().unwrap().len()
            })
            .join()
            .unwrap()
    })
    .unwrap();
    println!("scoped I/O ok {count}");
}
