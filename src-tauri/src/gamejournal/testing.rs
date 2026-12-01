//! A loopback HTTP server for the Game Journal tests: one canned answer per connection.

use std::io::{Read, Write};

pub struct Answer {
    text: String,
    /// Runs after the request is read and before the answer goes out.
    before: Option<Box<dyn FnOnce() + Send>>,
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Self { text, before: None }
    }
}

pub fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    )
}

pub fn after(before: impl FnOnce() + Send + 'static, text: String) -> Answer {
    Answer {
        text,
        before: Some(Box::new(before)),
    }
}

/// Serves `answers` in order; returns the origin and, once all were sent, the requests (head and body).
pub fn serve<A: Into<Answer>>(answers: Vec<A>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    serve_on(0, answers)
}

/// `serve` on `port`; 0 picks a free one.
pub fn serve_on<A: Into<Answer>>(
    port: u16,
    answers: Vec<A>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let answers: Vec<Answer> = answers.into_iter().map(Into::into).collect();
    let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        listener.set_nonblocking(true).unwrap();
        for answer in answers {
            // Bounded, so a test whose client never comes fails instead of hanging.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < deadline, "no request came");
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 4096];
            // The head, then as many body bytes as Content-Length says.
            loop {
                let n = stream.read(&mut buf).unwrap();
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text
                        .lines()
                        .find_map(|l| {
                            let l = l.to_ascii_lowercase();
                            l.strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if n == 0 || request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            seen.push(String::from_utf8_lossy(&request).to_string());
            if let Some(before) = answer.before {
                before();
            }
            _ = stream.write_all(answer.text.as_bytes());
        }
        seen
    });
    (origin, handle)
}

pub fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
