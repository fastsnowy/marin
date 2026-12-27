//! A scripted EDCB for tests that need answers `fake_mirakurun::edcb` does not give.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use marin_source::{Backend, ServerUrl};

pub const RELAY_VIEW_STREAM: i32 = 301;
pub const ENUM_PG_INFO_EX: i32 = 1029;
pub const FILE_COPY: i32 = 1060;
pub const NWTV_ID_SET_CH: i32 = 1073;
pub const EMPTY_VECTOR: [u8; 8] = [8, 0, 0, 0, 0, 0, 0, 0];

/// Answers each command with the body `answer` gives, or with an error for `None`. A relay sends
/// its body as the stream and stays open until the client leaves.
pub fn serve(answer: impl Fn(i32) -> Option<Vec<u8>> + Send + 'static) -> Backend {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = ServerUrl::parse(&format!("tcp://{}", listener.local_addr().unwrap())).unwrap();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let Ok(command) = read_command(&mut socket) else { continue };
            let body = answer(command);
            let relay = command == RELAY_VIEW_STREAM;
            let size = body.as_ref().filter(|_| !relay).map_or(0, Vec::len);
            let mut response = i32::from(body.is_some()).to_le_bytes().to_vec();
            response.extend((size as i32).to_le_bytes());
            response.extend(body.unwrap_or_default());
            let _ = socket.write_all(&response);
            if relay {
                std::thread::spawn(move || socket.read(&mut [0]));
            }
        }
    });
    Backend::new(url, || 1)
}

fn read_command(socket: &mut TcpStream) -> std::io::Result<i32> {
    let mut header = [0; 8];
    socket.read_exact(&mut header)?;
    let [command, len] = [0, 4].map(|at| i32::from_le_bytes(header[at..at + 4].try_into().unwrap()));
    socket.read_exact(&mut vec![0; len as usize])?;
    Ok(command)
}

/// `ChSet5.txt` with terrestrial services of these ids on network 32736.
pub fn channels(services: &[u16]) -> Vec<u8> {
    services.iter().map(|id| format!("局{id}\tGR\t32736\t32736\t{id}\t1\t0\t1\t1\t1\r\n")).collect::<String>().into_bytes()
}
