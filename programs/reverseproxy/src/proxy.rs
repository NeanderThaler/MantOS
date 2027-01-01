use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustls::{ServerConfig, ServerConnection, StreamOwned};

const BUFFER_SIZE: usize = 2048;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

fn again(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

fn flush(tls: &mut StreamOwned<ServerConnection, TcpStream>) -> io::Result<()> {
    match tls.flush() {
        Err(error) if again(&error) => Ok(()),
        result => result,
    }
}

pub fn proxy_connection(
    client: TcpStream,
    upstream: TcpStream,
    config: Arc<ServerConfig>,
) -> io::Result<()> {
    client.set_nonblocking(true)?;
    upstream.set_nonblocking(true)?;
    let mut connection = ServerConnection::new(config)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    connection.set_buffer_limit(Some(BUFFER_SIZE));
    let mut tls = StreamOwned::new(connection, client);
    let mut upstream = upstream;
    let mut client_bytes = [0u8; BUFFER_SIZE];
    let mut upstream_bytes = [0u8; BUFFER_SIZE];
    let mut client_length = 0;
    let mut client_sent = 0;
    let mut upstream_length = 0;
    let mut upstream_sent = 0;
    let mut client_eof = false;
    let mut upstream_eof = false;
    let mut close_sent = false;
    let mut last_activity = Instant::now();

    loop {
        if last_activity.elapsed() >= IDLE_TIMEOUT {
            return Ok(());
        }
        let mut progress = false;
        flush(&mut tls)?;

        if client_length == client_sent {
            client_length = 0;
            client_sent = 0;
            if !client_eof && !upstream_eof {
                match tls.read(&mut client_bytes) {
                    Ok(0) => {
                        client_eof = true;
                        let _ = upstream.shutdown(Shutdown::Write);
                        progress = true;
                    }
                    Ok(count) => {
                        client_length = count;
                        last_activity = Instant::now();
                        progress = true;
                    }
                    Err(error) if again(&error) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        if client_length > client_sent && !upstream_eof {
            match upstream.write(&client_bytes[client_sent..client_length]) {
                Ok(0) => {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "upstream closed"));
                }
                Ok(count) => {
                    client_sent += count;
                    last_activity = Instant::now();
                    progress = true;
                }
                Err(error) if again(&error) => {}
                Err(error) => return Err(error),
            }
            if client_sent == client_length {
                client_length = 0;
                client_sent = 0;
            }
        }

        if upstream_length == upstream_sent && !upstream_eof {
            upstream_length = 0;
            upstream_sent = 0;
            match upstream.read(&mut upstream_bytes) {
                Ok(0) => {
                    upstream_eof = true;
                    if !close_sent {
                        tls.conn.send_close_notify();
                        close_sent = true;
                    }
                    progress = true;
                }
                Ok(count) => {
                    upstream_length = count;
                    last_activity = Instant::now();
                    progress = true;
                }
                Err(error) if again(&error) => {}
                Err(error) => return Err(error),
            }
        }
        if upstream_length > upstream_sent {
            match tls.write(&upstream_bytes[upstream_sent..upstream_length]) {
                Ok(0) => {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "TLS closed"));
                }
                Ok(count) => {
                    upstream_sent += count;
                    last_activity = Instant::now();
                    progress = true;
                }
                Err(error) if again(&error) => {}
                Err(error) => return Err(error),
            }
            if upstream_sent == upstream_length {
                upstream_length = 0;
                upstream_sent = 0;
            }
        }
        flush(&mut tls)?;

        if upstream_eof && upstream_length == 0 && !tls.conn.wants_write() {
            let _ = tls.get_ref().shutdown(Shutdown::Both);
            return Ok(());
        }
        if !progress {
            thread::sleep(Duration::from_millis(1));
        }
    }
}
