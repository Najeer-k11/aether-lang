// A small HTTP server that counts, and a client that sends it many requests
// at once and then waits for all of the answers.
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Read, Result, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};

const BATCHES: i32 = 4000;
const TOGETHER: i32 = 64;

struct Request<'a> { path: &'a str, size: usize }

fn find(bytes: &[u8], part: &[u8]) -> Option<usize> { bytes.windows(part.len()).position(|w| w == part) }

/// The first request in some bytes, if all of it is there
fn parse_request(bytes: &[u8]) -> Option<Request<'_>> {
    let end = find(bytes, b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).unwrap_or("");
    let mut words = head.lines().next().unwrap_or("").split(' ');
    if words.next() != Some("GET") { return Some(Request { path: "", size: end + 4 }); }
    let path = words.next().unwrap_or("");
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length") && value.trim() != "0"
        {
            return Some(Request { path: "", size: end + 4 });
        }
    }
    Some(Request { path, size: end + 4 })
}

fn serve(listener: TcpListener) -> Result<()> {
    let (mut stream, _) = listener.accept()?;
    stream.set_nodelay(true)?;
    let mut counts: HashMap<String, i32> = HashMap::new();
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16384];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 { return Ok(()); }
        buffer.extend_from_slice(&chunk[..n]);
        let mut answers = String::new();
        let mut used = 0;
        while let Some(r) = parse_request(&buffer[used..]) {
            used += r.size;
            if let Some(name) = r.path.strip_prefix("/count/") {
                let count = counts.entry(name.to_string()).or_insert(0);
                *count += 1;
                let body = format!("{count}\n");
                write!(answers, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            } else {
                answers.push_str("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            }
        }
        buffer.drain(..used);
        stream.write_all(answers.as_bytes())?;
    }
}

fn ask(addr: SocketAddr) -> Result<(i64, usize)> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_nodelay(true)?;
    let mut x: i64 = 42;
    let (mut sum, mut size) = (0, 0);
    let mut chunk = [0u8; 16384];
    for _ in 0..BATCHES {
        let mut requests = String::new();
        for _ in 0..TOGETHER {
            x = (x * 1103515245 + 12345) % 2147483648;
            write!(requests, "GET /count/item{} HTTP/1.1\r\nHost: localhost\r\nAccept: text/plain\r\n\r\n", x / 64 % 1000).unwrap();
        }
        stream.write_all(requests.as_bytes())?;
        let (mut missing, mut buffer) = (TOGETHER, Vec::new());
        while missing > 0 {
            let n = stream.read(&mut chunk)?;
            if n == 0 { return Err(std::io::ErrorKind::UnexpectedEof.into()); }
            size += n;
            buffer.extend_from_slice(&chunk[..n]);
            // Each answer ends with a number and a line end behind the empty line.
            let mut used = 0;
            while let Some(i) = find(&buffer[used..], b"\r\n\r\n") {
                let body = used + i + 4;
                let Some(length) = find(&buffer[body..], b"\n") else { break };
                for b in &buffer[body..body + length] { sum += (b - b'0') as i64; }
                used = body + length + 1;
                missing -= 1;
            }
            buffer.drain(..used);
        }
    }
    Ok((sum, size))
}

fn main() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:47714")?;
    let addr = listener.local_addr()?;
    let server = std::thread::spawn(move || serve(listener));
    let (sum, size) = ask(addr)?;
    println!("{sum} {size}");
    server.join().unwrap()
}
